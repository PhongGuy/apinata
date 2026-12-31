#![cfg_attr(not(unix), allow(dead_code, unused_imports))]

use crate::git_branch::cloned;
use crate::git_support;

use std::fs;
use std::path::{Path, PathBuf};

use apinata_core::{
    Branch, GitError, GitOptions, RemoteBranch, SwitchError, Upstream, branches, commit,
    remote_branches, stage, switch_branch, switch_to_remote,
};
use git_support::{Sandbox, path_with, real_git, write};

fn find(sb: &Sandbox, root: &Path, name: &str) -> RemoteBranch {
    remote_branches(root, &sb.options())
        .unwrap()
        .into_iter()
        .find(|b| b.name == name)
        .unwrap()
}

fn head(sb: &Sandbox, root: &Path) -> String {
    sb.git(root, &["rev-parse", "--abbrev-ref", "HEAD"])
        .trim()
        .to_owned()
}

fn tip(sb: &Sandbox, root: &Path, rev: &str) -> String {
    sb.git(root, &["rev-parse", rev]).trim().to_owned()
}

/// The short upstream of local branch `name`, empty when it tracks nothing.
fn upstream(sb: &Sandbox, root: &Path, name: &str) -> String {
    let full = format!("refs/heads/{name}");
    sb.git(root, &["for-each-ref", "--format=%(upstream:short)", &full])
        .trim()
        .to_owned()
}

fn has_branch(sb: &Sandbox, root: &Path, name: &str) -> bool {
    let full = format!("refs/heads/{name}");
    sb.git(root, &["for-each-ref", "--format=%(refname)", &full])
        .trim()
        == full
}

/// Every `branch.<name>.*` line of the repository config.
fn branch_keys(sb: &Sandbox, root: &Path, name: &str) -> Vec<String> {
    let prefix = format!("branch.{name}.");
    sb.git(root, &["config", "--local", "--list"])
        .lines()
        .filter(|l| l.starts_with(&prefix))
        .map(str::to_owned)
        .collect()
}

/// Options whose git is a script: a command line holding `on` runs `action` (with `$REAL` the
/// real git), anything else is the real git.
#[cfg(unix)]
fn wrapped(sb: &Sandbox, on: &str, action: &str) -> GitOptions {
    let body = format!(
        "#!/bin/sh\nREAL='{}'\ncase \"$*\" in *\"{on}\"*) {action} ;; *) exec \"$REAL\" \"$@\" ;; esac\n",
        real_git().display()
    );
    let bin = sb.fake_git("wrapped", &body);
    sb.options().env("PATH", path_with(&bin))
}

/// A switch refused by git without changing anything.
#[cfg(unix)]
const REFUSE: &str = "echo 'fatal: refused' >&2; exit 1";

#[test]
fn creates_a_branch_that_tracks_the_remote_one() {
    let sb = Sandbox::new();
    let root = cloned(&sb);
    let feature = find(&sb, &root, "feature");
    let done = switch_to_remote(&root, &feature, &sb.options()).unwrap();
    assert_eq!(done.branch, "feature");
    assert_eq!(done.upstream, Upstream::Created);
    assert_eq!(head(&sb, &root), "feature");
    assert_eq!(
        sb.git(&root, &["rev-parse", "--abbrev-ref", "feature@{upstream}"])
            .trim(),
        "origin/feature"
    );
    assert!(root.join("b.txt").is_file());
}

#[test]
fn uses_the_existing_tracking_branch() {
    let sb = Sandbox::new();
    let root = cloned(&sb);
    sb.git(
        &root,
        &["switch", "-q", "--track", "-c", "work", "origin/feature"],
    );
    sb.git(&root, &["switch", "-q", "main"]);
    let feature = find(&sb, &root, "feature");
    assert_eq!(feature.local.as_deref(), Some("work"));
    let done = switch_to_remote(&root, &feature, &sb.options()).unwrap();
    assert_eq!(done.branch, "work");
    assert_eq!(done.upstream, Upstream::Kept);
    assert_eq!(head(&sb, &root), "work");
}

#[test]
fn any_change_refuses_the_switch_and_leaves_files_alone() {
    type Setup = fn(&Sandbox, &Path);
    let cases: [(&str, Setup); 3] = [
        ("unstaged", |_, r| write(r, "a.txt", "changed\n")),
        ("staged", |sb, r| {
            write(r, "a.txt", "changed\n");
            sb.git(r, &["add", "a.txt"]);
        }),
        ("outside the root", |_, r| write(r, "../a.txt", "changed\n")),
    ];
    for (name, setup) in cases {
        let sb = Sandbox::new();
        let repo = cloned(&sb);
        fs::create_dir(repo.join("sub")).unwrap();
        // The last case works from a subdirectory: the check covers the whole repository.
        let root = if name == "outside the root" {
            repo.join("sub")
        } else {
            repo.clone()
        };
        setup(&sb, &root);
        let before = fs::read_to_string(repo.join("a.txt")).unwrap();
        let feature = find(&sb, &repo, "feature");
        let r = switch_to_remote(&root, &feature, &sb.options());
        assert!(matches!(r, Err(SwitchError::Dirty)), "{name}: {r:?}");
        assert_eq!(head(&sb, &repo), "main", "{name}");
        assert_eq!(
            fs::read_to_string(repo.join("a.txt")).unwrap(),
            before,
            "{name}"
        );
    }
}

#[test]
fn a_same_named_local_branch_that_tracks_nothing_gets_the_upstream_and_keeps_its_tip() {
    let sb = Sandbox::new();
    let root = cloned(&sb);
    sb.git(&root, &["branch", "feature", "main"]);
    let feature = find(&sb, &root, "feature");
    assert_eq!(feature.local, None);
    let done = switch_to_remote(&root, &feature, &sb.options()).unwrap();
    assert_eq!(done.branch, "feature");
    assert_eq!(done.upstream, Upstream::Set);
    assert_eq!(head(&sb, &root), "feature");
    assert_eq!(upstream(&sb, &root, "feature"), "origin/feature");
    assert_eq!(tip(&sb, &root, "feature"), tip(&sb, &root, "main"));
}

#[test]
fn an_untracked_local_main_ahead_of_its_remote_gets_the_upstream_and_keeps_its_tip() {
    let sb = Sandbox::new();
    let root = cloned(&sb);
    write(&root, "c.txt", "c\n");
    sb.commit_all(&root, "ahead");
    sb.git(&root, &["branch", "--unset-upstream", "main"]);
    sb.git(
        &root,
        &["switch", "-q", "--track", "-c", "feature", "origin/feature"],
    );
    let ahead = tip(&sb, &root, "main");
    let main = find(&sb, &root, "main");
    assert_eq!(main.local, None);
    let done = switch_to_remote(&root, &main, &sb.options()).unwrap();
    assert_eq!(done.branch, "main");
    assert_eq!(done.upstream, Upstream::Set);
    assert_eq!(head(&sb, &root), "main");
    assert_eq!(upstream(&sb, &root, "main"), "origin/main");
    assert_eq!(tip(&sb, &root, "main"), ahead);
}

#[test]
fn a_same_named_local_branch_tracking_another_branch_is_left_as_is() {
    let sb = Sandbox::new();
    let root = cloned(&sb);
    sb.git(&root, &["branch", "--track", "feature", "origin/main"]);
    let feature = RemoteBranch::new("origin", "feature", None);
    let done = switch_to_remote(&root, &feature, &sb.options()).unwrap();
    assert_eq!(done.branch, "feature");
    assert_eq!(
        done.upstream,
        Upstream::Other {
            upstream: "origin/main".to_owned()
        }
    );
    assert_eq!(head(&sb, &root), "feature");
    assert_eq!(upstream(&sb, &root, "feature"), "origin/main");
    assert_eq!(tip(&sb, &root, "feature"), tip(&sb, &root, "origin/main"));
}

#[test]
fn an_option_shaped_name_never_starts_git() {
    let sb = Sandbox::new();
    let root = cloned(&sb);
    let bad = RemoteBranch::new("origin", "--orphan", None);
    let r = switch_to_remote(&root, &bad, &sb.options());
    assert!(
        matches!(&r, Err(SwitchError::Failed { stderr }) if stderr.contains("branch name")),
        "{r:?}"
    );
}

/// A held lock refuses the switch before git writes anything: no branch, no branch config, the
/// tree untouched and the lock kept. Once it is gone the same switch goes through.
#[test]
fn a_held_lock_refuses_the_switch_and_leaves_nothing_behind() {
    for name in [
        "HEAD.lock",
        "index.lock",
        "refs/heads/feature.lock",
        "config.lock",
    ] {
        let sb = Sandbox::new();
        let root = cloned(&sb);
        let held = root.join(".git").join(name);
        fs::write(&held, "").unwrap();
        let feature = find(&sb, &root, "feature");
        match switch_to_remote(&root, &feature, &sb.options()) {
            Err(e @ SwitchError::Busy { .. }) => {
                let SwitchError::Busy { lock } = &e else {
                    unreachable!()
                };
                assert_eq!(
                    lock.canonicalize().unwrap(),
                    held.canonicalize().unwrap(),
                    "{name}"
                );
                let same = GitError::Busy { lock: lock.clone() };
                assert_eq!(e.to_string(), same.to_string(), "{name}");
            }
            other => panic!("{name}: expected Busy, got {other:?}"),
        }
        assert!(!has_branch(&sb, &root, "feature"), "{name}: branch left");
        assert_eq!(
            branch_keys(&sb, &root, "feature"),
            [] as [String; 0],
            "{name}"
        );
        assert_eq!(head(&sb, &root), "main", "{name}");
        assert_eq!(sb.git(&root, &["status", "--porcelain"]), "", "{name}");
        assert!(held.exists(), "{name} was deleted");
        fs::remove_file(&held).unwrap();
        let done = switch_to_remote(&root, &feature, &sb.options()).unwrap();
        assert_eq!(done.upstream, Upstream::Created, "{name}");
        assert_eq!(head(&sb, &root), "feature", "{name}");
        assert_eq!(upstream(&sb, &root, "feature"), "origin/feature", "{name}");
    }
}

#[test]
fn a_held_ref_lock_never_refuses_a_switch_to_an_existing_branch() {
    let sb = Sandbox::new();
    let root = cloned(&sb);
    sb.git(&root, &["branch", "--track", "feature", "origin/feature"]);
    fs::write(root.join(".git/refs/heads/feature.lock"), "").unwrap();
    let feature = find(&sb, &root, "feature");
    assert_eq!(feature.local.as_deref(), Some("feature"));
    let done = switch_to_remote(&root, &feature, &sb.options()).unwrap();
    assert_eq!(done.upstream, Upstream::Kept);
    assert_eq!(head(&sb, &root), "feature");
}

/// Git can make the ref or set the upstream and then fail; the ref and its two tracking keys go,
/// while a key of the user's own in the same section stays.
#[cfg(unix)]
#[test]
fn a_branch_made_by_a_failed_track_is_rolled_back_but_user_keys_stay() {
    let steps = [" branch --no-track ", " branch --set-upstream-to="];
    for (step, description) in steps.into_iter().flat_map(|s| [(s, false), (s, true)]) {
        let sb = Sandbox::new();
        let root = cloned(&sb);
        if description {
            sb.git(&root, &["config", "branch.feature.description", "mine"]);
        }
        let opts = wrapped(&sb, step, "\"$REAL\" \"$@\"; exit 1");
        let r = switch_to_remote(&root, &find(&sb, &root, "feature"), &opts);
        assert!(matches!(r, Err(SwitchError::Failed { .. })), "{r:?}");
        assert!(!has_branch(&sb, &root, "feature"));
        let kept: Vec<String> = if description {
            vec!["branch.feature.description=mine".to_owned()]
        } else {
            Vec::new()
        };
        assert_eq!(branch_keys(&sb, &root, "feature"), kept);
        assert_eq!(head(&sb, &root), "main");
    }
}

/// A branch another process made at the same tip after the plan is not this call's to delete.
#[cfg(unix)]
#[test]
fn a_branch_made_meanwhile_by_another_process_is_never_rolled_back() {
    let sb = Sandbox::new();
    let root = cloned(&sb);
    let action = "\"$REAL\" update-ref refs/heads/feature refs/remotes/origin/feature; \
                  exec \"$REAL\" \"$@\"";
    let opts = wrapped(&sb, " branch --no-track ", action);
    let r = switch_to_remote(&root, &find(&sb, &root, "feature"), &opts);
    assert!(matches!(r, Err(SwitchError::Failed { .. })), "{r:?}");
    assert!(has_branch(&sb, &root, "feature"));
    assert_eq!(
        tip(&sb, &root, "feature"),
        tip(&sb, &root, "origin/feature")
    );
    assert_eq!(head(&sb, &root), "main");
}

// The files are checked against the commit the remote branch had before the fetch.
#[cfg(unix)]
#[test]
fn a_fetch_during_the_check_does_not_change_what_a_new_branch_gets() {
    let sb = Sandbox::new();
    let root = cloned(&sb);
    let feature = find(&sb, &root, "feature");
    let checked = tip(&sb, &root, "origin/feature");
    let commit = ["commit-tree", "-p", &checked, "-m", "newer", "HEAD^{tree}"];
    let newer = sb.git(&root, &commit).trim().to_owned();
    let to = format!("{newer}:refs/heads/feature");
    sb.git(&root, &["push", "-q", "origin", &to]);
    let tracking = "refs/remotes/origin/feature";
    sb.git(&root, &["update-ref", tracking, &checked]);
    let fetch = "\"$REAL\" fetch -q origin; exec \"$REAL\" \"$@\"";
    let done = switch_to_remote(&root, &feature, &wrapped(&sb, " checkout-index ", fetch)).unwrap();
    assert_eq!(done.upstream, Upstream::Created);
    assert_eq!(tip(&sb, &root, tracking), newer);
    assert_eq!(tip(&sb, &root, "refs/heads/feature"), checked);
    assert_eq!(head(&sb, &root), "feature");
    assert_eq!(upstream(&sb, &root, "feature"), "origin/feature");
    assert_eq!(sb.git(&root, &["status", "--porcelain"]), "");
}

#[cfg(unix)]
#[test]
fn a_switch_that_landed_but_exited_non_zero_is_a_success() {
    let sb = Sandbox::new();
    let root = cloned(&sb);
    let opts = wrapped(&sb, " switch ", "\"$REAL\" \"$@\"; exit 1");
    let done = switch_to_remote(&root, &find(&sb, &root, "feature"), &opts).unwrap();
    assert_eq!(done.upstream, Upstream::Created);
    assert_eq!(head(&sb, &root), "feature");
    assert_eq!(upstream(&sb, &root, "feature"), "origin/feature");
}

#[cfg(unix)]
#[test]
fn a_refused_switch_removes_the_branch_it_created() {
    let sb = Sandbox::new();
    let root = cloned(&sb);
    let opts = wrapped(&sb, " switch ", REFUSE);
    let r = switch_to_remote(&root, &find(&sb, &root, "feature"), &opts);
    assert!(
        matches!(&r, Err(SwitchError::Failed { stderr }) if stderr.contains("refused")),
        "{r:?}"
    );
    assert!(!has_branch(&sb, &root, "feature"));
    assert_eq!(branch_keys(&sb, &root, "feature"), [] as [String; 0]);
    assert_eq!(head(&sb, &root), "main");
}

/// The rollback deletes the branch only at the tip it created it on, so a branch something
/// else moved meanwhile is kept.
#[cfg(unix)]
#[test]
fn the_rollback_never_deletes_a_branch_that_moved() {
    let sb = Sandbox::new();
    let root = cloned(&sb);
    let action = format!("\"$REAL\" update-ref refs/heads/feature refs/heads/main; {REFUSE}");
    let opts = wrapped(&sb, " switch ", &action);
    let r = switch_to_remote(&root, &find(&sb, &root, "feature"), &opts);
    assert!(matches!(r, Err(SwitchError::Failed { .. })), "{r:?}");
    assert!(has_branch(&sb, &root, "feature"));
    assert_eq!(tip(&sb, &root, "feature"), tip(&sb, &root, "main"));
    assert_eq!(head(&sb, &root), "main");
}

#[cfg(unix)]
#[test]
fn a_refused_switch_removes_the_upstream_it_set() {
    let sb = Sandbox::new();
    let root = cloned(&sb);
    sb.git(&root, &["branch", "feature", "main"]);
    let opts = wrapped(&sb, " switch ", REFUSE);
    let r = switch_to_remote(&root, &find(&sb, &root, "feature"), &opts);
    assert!(matches!(r, Err(SwitchError::Failed { .. })), "{r:?}");
    assert!(has_branch(&sb, &root, "feature"));
    assert_eq!(tip(&sb, &root, "feature"), tip(&sb, &root, "main"));
    assert_eq!(upstream(&sb, &root, "feature"), "");
    assert_eq!(head(&sb, &root), "main");
}

/// The listed row of local branch `name`, or the remote-only row of `origin/<name>` when
/// `local` is false.
fn listed(sb: &Sandbox, root: &Path, name: &str, local: bool) -> Branch {
    branches(root, &sb.options())
        .unwrap()
        .into_iter()
        .find(|b| match (&b.local, &b.upstream) {
            (Some(l), _) if local => l == name,
            (None, Some(u)) if !local => u.name == name,
            _ => false,
        })
        .unwrap()
}

#[test]
fn switch_branch_to_a_local_only_branch_moves_head_and_writes_no_config() {
    let sb = Sandbox::new();
    let root = cloned(&sb);
    sb.git(&root, &["branch", "topic", "main"]);
    let config = fs::read_to_string(root.join(".git/config")).unwrap();
    let done = switch_branch(&root, &listed(&sb, &root, "topic", true), &sb.options()).unwrap();
    assert_eq!(done.branch, "topic");
    assert_eq!(done.upstream, Upstream::Unchanged);
    assert_eq!(head(&sb, &root), "topic");
    assert_eq!(
        fs::read_to_string(root.join(".git/config")).unwrap(),
        config
    );
}

#[test]
fn switch_branch_to_a_local_branch_over_a_held_head_lock_is_busy() {
    let sb = Sandbox::new();
    let root = cloned(&sb);
    // topic holds a file main lacks, so a switch git began would change the tree.
    sb.git(&root, &["switch", "-q", "-c", "topic"]);
    write(&root, "t.txt", "t\n");
    sb.commit_all(&root, "topic");
    sb.git(&root, &["switch", "-q", "main"]);
    let topic = listed(&sb, &root, "topic", true);
    let held = root.join(".git/HEAD.lock");
    fs::write(&held, "").unwrap();
    let r = switch_branch(&root, &topic, &sb.options());
    match r {
        Err(SwitchError::Busy { lock }) => {
            assert_eq!(lock.canonicalize().unwrap(), held.canonicalize().unwrap())
        }
        other => panic!("expected Busy, got {other:?}"),
    }
    assert_eq!(head(&sb, &root), "main");
    assert_eq!(sb.git(&root, &["status", "--porcelain"]), "");
    assert!(held.exists(), "HEAD.lock was deleted");
}

#[test]
fn switch_branch_to_a_local_branch_on_a_dirty_tree_is_refused() {
    let sb = Sandbox::new();
    let root = cloned(&sb);
    sb.git(&root, &["branch", "topic", "main"]);
    let topic = listed(&sb, &root, "topic", true);
    write(&root, "a.txt", "changed\n");
    let r = switch_branch(&root, &topic, &sb.options());
    assert!(matches!(r, Err(SwitchError::Dirty)), "{r:?}");
    assert_eq!(head(&sb, &root), "main");
}

/// `rel` marked `add -N` and removed: a ` D` entry with nothing behind it in `HEAD`.
fn add_n_removed(sb: &Sandbox, root: &Path, rel: &str) {
    write(root, rel, "new\n");
    sb.git(root, &["add", "-N", rel]);
    fs::remove_file(root.join(rel)).unwrap();
}

#[test]
fn an_add_n_gone_from_disk_does_not_block_a_switch_and_stays_in_the_index() {
    let sb = Sandbox::new();
    let root = cloned(&sb);
    sb.git(&root, &["branch", "topic", "main"]);
    let topic = listed(&sb, &root, "topic", true);
    add_n_removed(&sb, &root, "n.yml");
    switch_branch(&root, &topic, &sb.options()).expect("switch");
    assert_eq!(head(&sb, &root), "topic");
    assert_eq!(sb.git(&root, &["status", "--porcelain"]), " D n.yml\n");
}

#[test]
fn a_moved_add_n_left_behind_by_a_commit_does_not_block_a_switch() {
    let sb = Sandbox::new();
    let root = cloned(&sb);
    sb.git(&root, &["branch", "topic", "main"]);
    let topic = listed(&sb, &root, "topic", true);
    write(&root, "n.yml", "new\n");
    sb.git(&root, &["add", "-N", "n.yml"]);
    fs::rename(root.join("n.yml"), root.join("m.yml")).unwrap();
    stage(&root, &["m.yml"], &sb.options()).expect("stage");
    commit(&root, "m", &sb.options()).expect("commit");
    switch_branch(&root, &topic, &sb.options()).expect("switch");
    assert_eq!(head(&sb, &root), "topic");
}

#[test]
fn an_add_n_on_an_unborn_branch_does_not_block_a_switch() {
    let sb = Sandbox::new();
    let root = cloned(&sb);
    sb.git(&root, &["branch", "topic", "main"]);
    let topic = listed(&sb, &root, "topic", true);
    sb.git(&root, &["checkout", "-q", "--orphan", "fresh"]);
    sb.git(&root, &["rm", "-rfq", "."]);
    add_n_removed(&sb, &root, "n.yml");
    switch_branch(&root, &topic, &sb.options()).expect("switch");
    assert_eq!(head(&sb, &root), "topic");
}

#[test]
fn a_deleted_tracked_empty_file_stays_dirty() {
    let sb = Sandbox::new();
    let root = cloned(&sb);
    write(&root, "empty.yml", "");
    sb.commit_all(&root, "empty");
    sb.git(&root, &["branch", "topic", "main"]);
    let topic = listed(&sb, &root, "topic", true);
    fs::remove_file(root.join("empty.yml")).unwrap();
    let r = switch_branch(&root, &topic, &sb.options());
    assert!(matches!(r, Err(SwitchError::Dirty)), "{r:?}");
}

#[test]
fn an_add_n_beside_another_change_stays_dirty() {
    let sb = Sandbox::new();
    let root = cloned(&sb);
    sb.git(&root, &["branch", "topic", "main"]);
    let topic = listed(&sb, &root, "topic", true);
    add_n_removed(&sb, &root, "n.yml");
    write(&root, "a.txt", "changed\n");
    let r = switch_branch(&root, &topic, &sb.options());
    assert!(matches!(r, Err(SwitchError::Dirty)), "{r:?}");
}

#[test]
fn a_subfolder_collection_lets_an_add_n_elsewhere_through() {
    let sb = Sandbox::new();
    let root = cloned(&sb);
    write(&root, "sub/keep.yml", "k\n");
    sb.commit_all(&root, "sub");
    sb.git(&root, &["branch", "topic", "main"]);
    let topic = listed(&sb, &root, "topic", true);
    add_n_removed(&sb, &root, "other/n.yml");
    switch_branch(&root.join("sub"), &topic, &sb.options()).expect("switch");
    assert_eq!(head(&sb, &root), "topic");
}

#[test]
fn a_subfolder_collection_stays_dirty_on_a_tracked_deletion_elsewhere() {
    let sb = Sandbox::new();
    let root = cloned(&sb);
    write(&root, "sub/keep.yml", "k\n");
    write(&root, "other/empty.yml", "");
    sb.commit_all(&root, "sub");
    sb.git(&root, &["branch", "topic", "main"]);
    let topic = listed(&sb, &root, "topic", true);
    fs::remove_file(root.join("other/empty.yml")).unwrap();
    let r = switch_branch(&root.join("sub"), &topic, &sb.options());
    assert!(matches!(r, Err(SwitchError::Dirty)), "{r:?}");
}

#[test]
fn a_target_holding_the_add_n_path_fails_with_gits_text() {
    let sb = Sandbox::new();
    let root = cloned(&sb);
    sb.git(&root, &["checkout", "-q", "-b", "topic"]);
    write(&root, "n.yml", "theirs\n");
    sb.commit_all(&root, "n");
    sb.git(&root, &["checkout", "-q", "main"]);
    let topic = listed(&sb, &root, "topic", true);
    add_n_removed(&sb, &root, "n.yml");
    let r = switch_branch(&root, &topic, &sb.options());
    assert!(matches!(r, Err(SwitchError::Failed { .. })), "{r:?}");
    assert_eq!(head(&sb, &root), "main");
}

#[cfg(unix)]
#[test]
fn a_failed_head_lookup_stays_dirty() {
    let sb = Sandbox::new();
    let root = cloned(&sb);
    sb.git(&root, &["branch", "topic", "main"]);
    let topic = listed(&sb, &root, "topic", true);
    add_n_removed(&sb, &root, "n.yml");
    let r = switch_branch(&root, &topic, &wrapped(&sb, "ls-tree", REFUSE));
    assert!(matches!(r, Err(SwitchError::Dirty)), "{r:?}");
}

#[test]
fn switch_branch_to_a_branch_checked_out_in_another_worktree_fails() {
    let sb = Sandbox::new();
    let root = cloned(&sb);
    sb.git(&root, &["branch", "topic", "main"]);
    let topic = listed(&sb, &root, "topic", true);
    let other = sb.path().join("other-worktree");
    sb.git(
        &root,
        &["worktree", "add", "-q", other.to_str().unwrap(), "topic"],
    );
    let r = switch_branch(&root, &topic, &sb.options());
    assert!(matches!(r, Err(SwitchError::Failed { .. })), "{r:?}");
    assert_eq!(head(&sb, &root), "main");
}

#[test]
fn switch_branch_to_a_deleted_local_branch_fails_by_name() {
    let sb = Sandbox::new();
    let root = cloned(&sb);
    sb.git(&root, &["branch", "topic", "main"]);
    let topic = listed(&sb, &root, "topic", true);
    sb.git(&root, &["branch", "-D", "topic"]);
    match switch_branch(&root, &topic, &sb.options()) {
        Err(SwitchError::Failed { stderr }) => {
            assert_eq!(stderr, "no local branch named topic")
        }
        other => panic!("expected Failed, got {other:?}"),
    }
}

#[test]
fn switch_branch_on_a_remote_only_row_creates_a_tracking_branch() {
    let sb = Sandbox::new();
    let root = cloned(&sb);
    let feature = listed(&sb, &root, "feature", false);
    let done = switch_branch(&root, &feature, &sb.options()).unwrap();
    assert_eq!(done.branch, "feature");
    assert_eq!(done.upstream, Upstream::Created);
    assert_eq!(head(&sb, &root), "feature");
    assert_eq!(upstream(&sb, &root, "feature"), "origin/feature");
}

/// Bytes no text normalisation would keep: a CR, a NUL and invalid UTF-8.
const LOOSE: &[u8] = b"mine\r\n\0\xff\n";

#[test]
fn an_unrelated_untracked_file_does_not_block_a_switch_and_stays_byte_for_byte() {
    let sb = Sandbox::new();
    let root = cloned(&sb);
    sb.git(&root, &["branch", "topic", "main"]);
    let topic = listed(&sb, &root, "topic", true);
    fs::write(root.join("loose.bin"), LOOSE).unwrap();
    switch_branch(&root, &topic, &sb.options()).expect("switch to a local branch");
    assert_eq!(head(&sb, &root), "topic");
    assert_eq!(fs::read(root.join("loose.bin")).unwrap(), LOOSE);
    let feature = find(&sb, &root, "feature");
    switch_to_remote(&root, &feature, &sb.options()).expect("switch to a remote branch");
    assert_eq!(head(&sb, &root), "feature");
    assert_eq!(fs::read(root.join("loose.bin")).unwrap(), LOOSE);
    assert_eq!(sb.git(&root, &["status", "--porcelain"]), "?? loose.bin\n");
}

#[test]
fn an_untracked_file_the_remote_branch_holds_refuses_the_switch_by_name() {
    let sb = Sandbox::new();
    let root = cloned(&sb);
    fs::write(root.join("b.txt"), LOOSE).unwrap();
    let feature = find(&sb, &root, "feature");
    let r = switch_to_remote(&root, &feature, &sb.options());
    let Err(e @ SwitchError::WouldOverwrite { paths }) = &r else {
        panic!("expected WouldOverwrite, got {r:?}");
    };
    assert_eq!(paths, &["b.txt"]);
    assert_eq!(
        e.to_string(),
        "Switching would overwrite the untracked file b.txt. Move it, then switch again."
    );
    assert_eq!(head(&sb, &root), "main");
    assert!(
        !has_branch(&sb, &root, "feature"),
        "the new branch was left"
    );
    assert!(branch_keys(&sb, &root, "feature").is_empty());
    assert_eq!(fs::read(root.join("b.txt")).unwrap(), LOOSE);
    assert_eq!(sb.git(&root, &["status", "--porcelain"]), "?? b.txt\n");
}

#[test]
fn untracked_files_a_local_branch_holds_refuse_the_switch_by_name() {
    let sb = Sandbox::new();
    let root = cloned(&sb);
    sb.git(&root, &["switch", "-q", "-c", "topic"]);
    write(&root, "b.txt", "theirs\n");
    write(&root, "d/c.txt", "theirs\n");
    sb.commit_all(&root, "topic");
    sb.git(&root, &["switch", "-q", "main"]);
    let topic = listed(&sb, &root, "topic", true);
    fs::write(root.join("b.txt"), LOOSE).unwrap();
    write(&root, "d/c.txt", "mine\n");
    let before = tip(&sb, &root, "HEAD");
    let r = switch_branch(&root, &topic, &sb.options());
    let Err(e @ SwitchError::WouldOverwrite { paths }) = &r else {
        panic!("expected WouldOverwrite, got {r:?}");
    };
    assert_eq!(paths, &["b.txt", "d/c.txt"]);
    assert_eq!(
        e.to_string(),
        "Switching would overwrite these untracked files: b.txt, d/c.txt. \
         Move them, then switch again."
    );
    assert_eq!(head(&sb, &root), "main");
    assert_eq!(tip(&sb, &root, "HEAD"), before);
    assert_eq!(fs::read(root.join("b.txt")).unwrap(), LOOSE);
    assert_eq!(fs::read_to_string(root.join("d/c.txt")).unwrap(), "mine\n");
}

#[test]
fn a_switch_keeps_an_ignored_file() {
    for remote in [false, true] {
        let sb = Sandbox::new();
        let root = cloned(&sb);
        sb.git(&root, &["switch", "-q", "-c", "topic"]);
        write(&root, ".env", "theirs\n");
        write(&root, "d.own", "theirs\n");
        sb.commit_all(&root, "topic");
        sb.git(&root, &["switch", "-q", "main"]);
        if remote {
            sb.git(&root, &["push", "-q", "origin", "topic"]);
            sb.git(&root, &["branch", "-q", "-D", "topic"]);
        }
        write(&root, ".git/info/exclude", ".env\n*.own\n");
        write(&root, ".env", "mine\n");
        write(&root, "d.own/deep/mine", "mine\n");
        let row = listed(&sb, &root, "topic", !remote);
        let r = switch_branch(&root, &row, &sb.options());
        let Err(SwitchError::WouldOverwrite { paths }) = &r else {
            panic!("expected WouldOverwrite, got {r:?}");
        };
        assert_eq!(paths, &["d.own/deep/mine", ".env"]);
        assert_eq!(head(&sb, &root), "main");
        assert_eq!(has_branch(&sb, &root, "topic"), !remote);

        fs::remove_dir_all(root.join("d.own")).unwrap();
        let told = switch_branch(&root, &row, &sb.options()).unwrap_err();
        assert_eq!(
            told.to_string(),
            "Switching would overwrite the untracked file .env. Move it, then switch again."
        );
        for rel in [".env", "opencollection.yml"] {
            assert!(root.join(rel).is_file(), "{rel}");
        }
        assert_eq!(fs::read_to_string(root.join(".env")).unwrap(), "mine\n");
    }
}

#[test]
fn a_folder_in_the_way_is_never_called_a_file() {
    // What my folder holds, and the file in it that I am told.
    for (files, told) in [
        (&[".DS_Store"][..], "s.own/.DS_Store"),
        (&["deep/.DS_Store"], "s.own/deep/.DS_Store"),
        (&[".DS_Store", "z"], "s.own/z"),
    ] {
        let sb = Sandbox::new();
        let root = cloned(&sb);
        sb.git(&root, &["switch", "-q", "-c", "topic"]);
        write(&root, "s.own", "theirs\n");
        sb.commit_all(&root, "topic");
        sb.git(&root, &["switch", "-q", "main"]);
        write(&root, ".git/info/exclude", "*.own\n");
        for file in files {
            write(&root, &format!("s.own/{file}"), "mine\n");
        }
        let topic = listed(&sb, &root, "topic", true);
        let r = switch_branch(&root, &topic, &sb.options());
        let Err(SwitchError::WouldOverwrite { paths }) = &r else {
            panic!("expected WouldOverwrite, got {r:?}");
        };
        assert_eq!(paths, &[told]);
        assert_eq!(head(&sb, &root), "main");
    }
}

/// What the branch `topic` has where `main` has the submodule `sub`.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Topic {
    File,
    NewCommit,
    Folder,
    Gone,
    Same,
}

/// How git was told not to show what is at a submodule.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Hidden {
    ByTheTeam,
    Here,
    No,
}

fn with_submodule(sb: &Sandbox, topic: Topic, hidden: Hidden, remote: bool) -> PathBuf {
    with_submodule_at(sb, "sub", topic, hidden, remote)
}

/// A clone on `main`, which has a submodule at `at`, with nothing on disk there. `topic` is a
/// branch here, or only on the remote.
fn with_submodule_at(
    sb: &Sandbox,
    at: &str,
    topic: Topic,
    hidden: Hidden,
    remote: bool,
) -> PathBuf {
    let root = cloned(sb);
    let git = |args: &[&str]| sb.git(&root, args);
    let submodule = |digit: &str| {
        let entry = format!("160000,{},{at}", digit.repeat(40));
        git(&["update-index", "--add", "--cacheinfo", &entry]);
    };
    if hidden == Hidden::ByTheTeam {
        let text = format!("[submodule \"sub\"]\n\tpath = {at}\n\turl = ./lib\n\tignore = all\n");
        write(&root, ".gitmodules", &text);
        git(&["add", ".gitmodules"]);
    }
    submodule("1");
    git(&["commit", "-q", "-m", "sub"]);
    git(&["switch", "-q", "-c", "topic"]);
    let blob = tip(sb, &root, "HEAD:a.txt");
    match topic {
        Topic::NewCommit => submodule("2"),
        Topic::Same => {
            write(&root, "t.txt", "t\n");
            git(&["add", "t.txt"]);
        }
        Topic::File | Topic::Folder | Topic::Gone => {
            git(&["update-index", "--force-remove", at]);
            let rel = match topic {
                Topic::File => at.to_owned(),
                _ => format!("{at}/x"),
            };
            if topic != Topic::Gone {
                let entry = format!("100644,{blob},{rel}");
                git(&["update-index", "--add", "--cacheinfo", &entry]);
            }
        }
    }
    git(&["commit", "-q", "-m", "topic"]);
    // Without a checkout, since the files on disk never followed the index.
    git(&["symbolic-ref", "HEAD", "refs/heads/main"]);
    git(&["read-tree", "main"]);
    let _ = fs::remove_file(root.join("t.txt"));
    if remote {
        git(&["push", "-q", "origin", "topic"]);
        git(&["branch", "-q", "-D", "topic"]);
    }
    if hidden == Hidden::Here {
        git(&["config", "diff.ignoreSubmodules", "all"]);
    }
    let _ = fs::remove_dir(root.join("sub"));
    root
}

/// Puts a file of mine, or a link to a folder outside, at `sub`.
#[cfg(unix)]
fn put_mine(sb: &Sandbox, root: &Path, link: bool) {
    write(sb.path(), "outside/f", "mine\n");
    match link {
        true => std::os::unix::fs::symlink(sb.path().join("outside"), root.join("sub")).unwrap(),
        false => write(root, "sub", "mine\n"),
    }
}

#[cfg(unix)]
fn mine_is_there(sb: &Sandbox, root: &Path, link: bool) -> bool {
    let outside = sb.path().join("outside");
    assert_eq!(fs::read_to_string(outside.join("f")).unwrap(), "mine\n");
    match link {
        true => fs::read_link(root.join("sub")).is_ok_and(|to| to == outside),
        false => fs::read_to_string(root.join("sub")).is_ok_and(|text| text == "mine\n"),
    }
}

#[cfg(unix)]
#[test]
fn a_switch_keeps_my_file_in_the_place_of_a_hidden_submodule() {
    let mut lost = Vec::new();
    for topic in [Topic::File, Topic::NewCommit, Topic::Folder] {
        for hidden in [Hidden::ByTheTeam, Hidden::Here] {
            for (link, remote) in [(false, false), (false, true), (true, false), (true, true)] {
                let sb = Sandbox::new();
                let root = with_submodule(&sb, topic, hidden, remote);
                put_mine(&sb, &root, link);
                assert_eq!(sb.git(&root, &["status", "--porcelain"]), "");
                let state = || {
                    let index = sb.git(&root, &["ls-files", "-s"]);
                    (head(&sb, &root), tip(&sb, &root, "HEAD"), index)
                };
                let before = state();
                let row = listed(&sb, &root, "topic", !remote);
                let got = switch_branch(&root, &row, &sb.options());
                let told =
                    matches!(&got, Err(SwitchError::WouldOverwrite { paths }) if *paths == ["sub"]);
                if !told || state() != before || !mine_is_there(&sb, &root, link) {
                    lost.push(format!(
                        "{topic:?}, {hidden:?}, link: {link}, remote: {remote}: {got:?}"
                    ));
                    continue;
                }
                assert_eq!(has_branch(&sb, &root, "topic"), !remote);
                assert!(branch_keys(&sb, &root, "topic").is_empty());
            }
        }
    }
    assert!(lost.is_empty(), "{lost:#?}");
}

#[cfg(unix)]
#[test]
fn a_submodule_that_loses_nothing_does_not_stop_a_switch() {
    let switched = |sb: &Sandbox, root: &Path, remote: bool| {
        let row = listed(sb, root, "topic", !remote);
        switch_branch(root, &row, &sb.options()).unwrap();
        assert_eq!(head(sb, root), "topic");
    };
    for remote in [false, true] {
        // A folder stays, with all that is in it, when only the submodule's commit moves.
        for hidden in [Hidden::No, Hidden::Here] {
            let sb = Sandbox::new();
            let root = with_submodule(&sb, Topic::NewCommit, hidden, remote);
            fs::create_dir(root.join("sub")).unwrap();
            if hidden == Hidden::Here {
                write(&root, "sub/work", "mine\n");
            }
            switched(&sb, &root, remote);
            assert!(root.join("sub").is_dir());
            assert_eq!(root.join("sub/work").exists(), hidden == Hidden::Here);
        }
        // Nothing is there.
        for topic in [Topic::File, Topic::NewCommit, Topic::Folder, Topic::Gone] {
            let sb = Sandbox::new();
            let root = with_submodule(&sb, topic, Hidden::Here, remote);
            switched(&sb, &root, remote);
        }
        // The branch writes nothing where my file is.
        for topic in [Topic::Same, Topic::Gone] {
            for link in [false, true] {
                let sb = Sandbox::new();
                let root = with_submodule(&sb, topic, Hidden::Here, remote);
                put_mine(&sb, &root, link);
                switched(&sb, &root, remote);
                assert!(mine_is_there(&sb, &root, link), "{topic:?}, link: {link}");
            }
        }
    }
}

#[cfg(unix)]
#[test]
fn a_failed_look_at_the_submodules_refuses_the_switch() {
    for remote in [false, true] {
        let sb = Sandbox::new();
        let root = with_submodule(&sb, Topic::File, Hidden::Here, remote);
        let row = listed(&sb, &root, "topic", !remote);
        let opts = wrapped(&sb, "diff-tree", "echo broken >&2; exit 1");
        let got = switch_branch(&root, &row, &opts);
        assert!(
            matches!(&got, Err(SwitchError::Failed { stderr }) if stderr.contains("broken")),
            "{got:?}"
        );
        assert_eq!(head(&sb, &root), "main");
        assert_eq!(has_branch(&sb, &root, "topic"), !remote);
    }
}

#[cfg(unix)]
#[test]
fn a_switch_keeps_my_link_in_the_place_of_a_folder_above_a_hidden_submodule() {
    let mut lost = Vec::new();
    for topic in [Topic::File, Topic::NewCommit, Topic::Folder] {
        for hidden in [Hidden::ByTheTeam, Hidden::Here] {
            for remote in [false, true] {
                let sb = Sandbox::new();
                let root = with_submodule_at(&sb, "d/sub", topic, hidden, remote);
                let _ = fs::remove_dir(root.join("d"));
                // The link leads to a folder that has a `sub` of its own.
                let outside = sb.path().join("outside");
                write(&outside, "sub", "mine\n");
                std::os::unix::fs::symlink(&outside, root.join("d")).unwrap();
                let row = listed(&sb, &root, "topic", !remote);
                let before = (tip(&sb, &root, "HEAD"), sb.git(&root, &["ls-files", "-s"]));
                let got = switch_branch(&root, &row, &sb.options());
                let after = (tip(&sb, &root, "HEAD"), sb.git(&root, &["ls-files", "-s"]));
                let told =
                    matches!(&got, Err(SwitchError::WouldOverwrite { paths }) if *paths == ["d"]);
                let kept = fs::read_link(root.join("d")).is_ok_and(|to| to == outside);
                if !told || !kept || before != after {
                    lost.push(format!("{topic:?}, {hidden:?}, remote: {remote}: {got:?}"));
                    continue;
                }
                assert_eq!(fs::read_to_string(outside.join("sub")).unwrap(), "mine\n");
                assert_eq!(head(&sb, &root), "main");
                assert_eq!(has_branch(&sb, &root, "topic"), !remote);
            }
        }
    }
    assert!(lost.is_empty(), "{lost:#?}");
}

#[test]
fn a_tracking_branch_that_is_gone_is_named_as_such() {
    let sb = Sandbox::new();
    let root = cloned(&sb);
    sb.git(&root, &["branch", "--track", "work", "origin/feature"]);
    let feature = find(&sb, &root, "feature");
    assert_eq!(feature.local.as_deref(), Some("work"));
    sb.git(&root, &["branch", "-q", "-D", "work"]);
    write(&root, "b.txt", "mine\n");
    let got = switch_to_remote(&root, &feature, &sb.options());
    assert!(
        matches!(&got, Err(SwitchError::Failed { stderr }) if stderr == "no local branch named work"),
        "{got:?}"
    );
}
