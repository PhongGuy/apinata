//! `stage`, `unstage` and `commit` against real repositories built by the git CLI in a sandbox.
#![cfg_attr(not(unix), allow(dead_code, unused_imports))]

use crate::git_support;

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use apinata_core::{
    CommitError, CommitOutcome, FileStatus, GitError, GitOptions, GitState, StageState, Staged,
    collection_status_with, commit, conflict_refusal, conflicts_under, stage, unstage,
};
use git_support::{Sandbox, assert_no_ambient_identity, write};

/// Repository `r` with `col/{a,b,c,d}.yml` and `other/o.txt` committed; returns (repo, col).
fn committed(sb: &Sandbox) -> (PathBuf, PathBuf) {
    let repo = sb.repo("r");
    for name in ["a", "b", "c", "d"] {
        write(&repo, &format!("col/{name}.yml"), &format!("{name}\n"));
    }
    write(&repo, "other/o.txt", "o\n");
    sb.commit_all(&repo, "base");
    let col = repo.join("col");
    (repo, col)
}

fn changes(sb: &Sandbox, col: &Path) -> BTreeMap<String, (FileStatus, StageState)> {
    match collection_status_with(col, &sb.options()).expect("status") {
        GitState::Repo(s) => s
            .files
            .into_iter()
            .map(|(path, f)| {
                let state = s.stage[&path];
                (path.to_string_lossy().into_owned(), (f, state))
            })
            .collect(),
        other => panic!("{other:?}"),
    }
}

fn state(sb: &Sandbox, col: &Path, rel: &str) -> StageState {
    changes(sb, col)
        .get(rel)
        .unwrap_or_else(|| panic!("{rel} unchanged"))
        .1
}

#[test]
fn stage_and_unstage_modified_untracked_and_deleted_files() {
    let sb = Sandbox::new();
    let (_repo, col) = committed(&sb);
    write(&col, "a.yml", "changed\n");
    write(&col, "new.yml", "n\n");
    fs::remove_file(col.join("b.yml")).unwrap();
    let all = ["a.yml", "new.yml", "b.yml"];
    for rel in all {
        assert_eq!(state(&sb, &col, rel), StageState::Unstaged, "{rel}");
    }
    stage(&col, &all, &sb.options()).expect("stage");
    for rel in all {
        assert_eq!(state(&sb, &col, rel), StageState::Staged, "{rel}");
    }
    unstage(&col, &all, &sb.options()).expect("unstage");
    for rel in all {
        assert_eq!(state(&sb, &col, rel), StageState::Unstaged, "{rel}");
    }
    assert_eq!(changes(&sb, &col)["new.yml"].0, FileStatus::Untracked);
}

#[test]
fn a_worktree_rename_stages_whole_through_its_two_paths() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    fs::rename(col.join("c.yml"), col.join("c2.yml")).unwrap();
    sb.git(&repo, &["add", "-N", "col/c2.yml"]);
    let before = changes(&sb, &col);
    assert_eq!(before["c2.yml"], (FileStatus::Added, StageState::Unstaged));
    assert_eq!(before["c.yml"], (FileStatus::Deleted, StageState::Unstaged));
    stage(&col, &["c2.yml", "c.yml"], &sb.options()).expect("stage");
    let after = changes(&sb, &col);
    assert_eq!(after.len(), 1, "{after:?}");
    assert_eq!(
        after["c2.yml"],
        (
            FileStatus::Renamed {
                from: PathBuf::from("c.yml")
            },
            StageState::Staged
        )
    );
}

#[test]
fn a_chain_of_two_renames_stages_through_the_new_path_alone() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    sb.git(&repo, &["mv", "col/c.yml", "col/b2.yml"]);
    fs::rename(col.join("b2.yml"), col.join("c3.yml")).unwrap();
    sb.git(&repo, &["add", "-N", "col/c3.yml"]);
    assert_eq!(state(&sb, &col, "c.yml"), StageState::Staged);
    stage(&col, &["c3.yml"], &sb.options()).expect("stage");
    assert_eq!(state(&sb, &col, "c3.yml"), StageState::Staged);
}

#[test]
fn unstaging_a_rename_also_resets_the_old_name() {
    let sb = Sandbox::new();
    let (_repo, col) = committed(&sb);
    fs::rename(col.join("c.yml"), col.join("c2.yml")).unwrap();
    stage(&col, &["c.yml", "c2.yml"], &sb.options()).expect("stage");
    let before = changes(&sb, &col);
    assert_eq!(
        before["c2.yml"],
        (
            FileStatus::Renamed {
                from: PathBuf::from("c.yml")
            },
            StageState::Staged
        )
    );
    unstage(&col, &["c2.yml"], &sb.options()).expect("unstage");
    let after = changes(&sb, &col);
    assert_eq!(
        after["c2.yml"],
        (FileStatus::Untracked, StageState::Unstaged)
    );
    assert_eq!(after["c.yml"], (FileStatus::Deleted, StageState::Unstaged));
}

#[test]
fn an_add_n_moved_away_stages_and_commits_through_its_new_path() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    write(&col, "n.yml", "n\n");
    sb.git(&repo, &["add", "-N", "col/n.yml"]);
    fs::rename(col.join("n.yml"), col.join("m.yml")).unwrap();
    stage(&col, &["m.yml"], &sb.options()).expect("stage");
    commit(&col, "m", &sb.options()).expect("commit");
    assert!(changes(&sb, &col).is_empty(), "{:?}", changes(&sb, &col));
    assert_eq!(
        sb.git(&repo, &["ls-tree", "--name-only", "HEAD", "col/m.yml"])
            .trim(),
        "col/m.yml"
    );
}

/// `a.yml` renamed to `gone.yml` in the index and removed from disk: `RD`, or `D.` for `a.yml`.
fn renamed_then_removed(sb: &Sandbox, repo: &Path, col: &Path) {
    sb.git(repo, &["mv", "col/a.yml", "col/gone.yml"]);
    fs::remove_file(col.join("gone.yml")).unwrap();
}

#[test]
fn a_renamed_away_origin_is_a_staged_deletion() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    renamed_then_removed(&sb, &repo, &col);
    let now = changes(&sb, &col);
    assert_eq!(now.len(), 2, "{now:?}");
    assert_eq!(now["a.yml"], (FileStatus::Deleted, StageState::Staged));
    assert_eq!(now["gone.yml"], (FileStatus::Added, StageState::StagedGone));
}

#[test]
fn a_renamed_away_origin_back_on_disk_stages_as_modified() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    renamed_then_removed(&sb, &repo, &col);
    write(&col, "a.yml", "back\n");
    assert_eq!(
        changes(&sb, &col)["a.yml"],
        (FileStatus::Modified, StageState::Both)
    );
    stage(&col, &["a.yml"], &sb.options()).expect("stage");
    assert_eq!(state(&sb, &col, "a.yml"), StageState::Staged);
}

#[test]
fn a_rename_moved_on_and_staged_leaves_a_staged_deletion_at_its_origin() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    sb.git(&repo, &["mv", "col/c.yml", "col/b2.yml"]);
    fs::rename(col.join("b2.yml"), col.join("d2.yml")).unwrap();
    sb.git(&repo, &["add", "-N", "col/d2.yml"]);
    sb.git(&repo, &["add", "-A", "--", "col/d2.yml"]);
    let now = changes(&sb, &col);
    assert_eq!(now.len(), 3, "{now:?}");
    assert_eq!(now["b2.yml"], (FileStatus::Added, StageState::StagedGone));
    assert_eq!(now["c.yml"], (FileStatus::Deleted, StageState::Staged));
    assert_eq!(now["d2.yml"], (FileStatus::Added, StageState::Staged));
}

#[test]
fn staging_a_renamed_away_origin_does_not_block_the_other_paths() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    renamed_then_removed(&sb, &repo, &col);
    write(&col, "b.yml", "changed\n");
    stage(&col, &["a.yml", "b.yml"], &sb.options()).expect("stage");
    assert_eq!(state(&sb, &col, "b.yml"), StageState::Staged);
    assert_eq!(state(&sb, &col, "a.yml"), StageState::Staged);
}

#[test]
fn staging_a_plain_staged_deletion_does_not_block_the_other_paths() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    sb.git(&repo, &["rm", "-q", "col/a.yml"]);
    write(&col, "b.yml", "changed\n");
    stage(&col, &["a.yml", "b.yml"], &sb.options()).expect("stage");
    assert_eq!(state(&sb, &col, "b.yml"), StageState::Staged);
    assert_eq!(
        changes(&sb, &col)["a.yml"],
        (FileStatus::Deleted, StageState::Staged)
    );
}

#[test]
fn a_staged_deletion_under_a_file_now_at_its_parent_does_not_block_the_other_paths() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    write(&col, "sub/x.yml", "x\n");
    sb.commit_all(&repo, "sub");
    sb.git(&repo, &["rm", "-q", "col/sub/x.yml"]);
    write(&col, "sub", "a file now\n");
    write(&col, "b.yml", "changed\n");
    stage(&col, &["sub/x.yml", "b.yml"], &sb.options()).expect("stage");
    assert_eq!(state(&sb, &col, "b.yml"), StageState::Staged);
    assert_eq!(state(&sb, &col, "sub/x.yml"), StageState::Staged);
}

#[test]
fn staging_only_staged_deletions_is_a_no_op() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    sb.git(&repo, &["rm", "-q", "col/a.yml"]);
    let before = changes(&sb, &col);
    stage(&col, &["a.yml"], &sb.options()).expect("stage");
    assert_eq!(changes(&sb, &col), before);
}

#[test]
fn a_mistyped_path_still_fails_and_stages_nothing() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    sb.git(&repo, &["rm", "-q", "col/a.yml"]);
    write(&col, "b.yml", "changed\n");
    let err = stage(&col, &["typo.yml", "a.yml", "b.yml"], &sb.options()).unwrap_err();
    assert!(matches!(err, GitError::Failed { .. }), "{err:?}");
    assert_eq!(state(&sb, &col, "b.yml"), StageState::Unstaged);
}

#[test]
fn a_deletion_with_a_staged_change_still_reaches_git() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    write(&col, "a.yml", "changed\n");
    sb.git(&repo, &["add", "col/a.yml"]);
    fs::remove_file(col.join("a.yml")).unwrap();
    assert_eq!(state(&sb, &col, "a.yml"), StageState::StagedGone);
    stage(&col, &["a.yml"], &sb.options()).expect("stage");
    assert_eq!(state(&sb, &col, "a.yml"), StageState::Staged);
}

#[cfg(unix)]
#[test]
fn stage_reads_the_status_only_for_a_path_gone_from_disk() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    write(&col, "b.yml", "changed\n");
    let calls = sb.path().join("calls");
    let body = format!(
        "#!/bin/sh\necho \"$*\" >> '{}'\nexec '{}' \"$@\"\n",
        calls.display(),
        git_support::real_git().display()
    );
    let bin = sb.fake_git("logged", &body);
    let options = sb.options().env("PATH", git_support::path_with(&bin));
    let statuses = || {
        fs::read_to_string(&calls)
            .unwrap()
            .lines()
            .filter(|line| line.contains("status"))
            .count()
    };
    stage(&col, &["b.yml"], &options).expect("stage");
    assert_eq!(statuses(), 0);
    sb.git(&repo, &["rm", "-q", "col/a.yml"]);
    stage(&col, &["a.yml"], &options).expect("stage");
    assert_eq!(statuses(), 1);
}

#[test]
fn a_file_changed_again_after_staging_is_both_until_restaged() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    write(&col, "a.yml", "one\n");
    stage(&col, &["a.yml"], &sb.options()).expect("stage");
    write(&col, "a.yml", "two\n");
    assert_eq!(state(&sb, &col, "a.yml"), StageState::Both);
    stage(&col, &["a.yml"], &sb.options()).expect("restage");
    assert_eq!(state(&sb, &col, "a.yml"), StageState::Staged);

    sb.git(&repo, &["rm", "-q", "--cached", "col/b.yml"]);
    let changes = changes(&sb, &col);
    assert_eq!(changes["b.yml"], (FileStatus::Modified, StageState::Both));
}

#[test]
fn an_unborn_repository_stages_and_unstages() {
    let sb = Sandbox::new();
    let repo = sb.repo("r");
    write(&repo, "col/a.yml", "a\n");
    let col = repo.join("col");
    stage(&col, &["a.yml"], &sb.options()).expect("stage");
    assert_eq!(
        changes(&sb, &col)["a.yml"],
        (FileStatus::Added, StageState::Staged)
    );
    unstage(&col, &["a.yml"], &sb.options()).expect("unstage");
    assert_eq!(
        changes(&sb, &col)["a.yml"],
        (FileStatus::Untracked, StageState::Unstaged)
    );
}

#[test]
fn a_nested_collection_stages_only_itself() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    write(&col, "a.yml", "changed\n");
    write(&repo, "other/o.txt", "changed\n");
    stage(&col, &["."], &sb.options()).expect("stage all");
    assert_eq!(
        sb.git(&repo, &["diff", "--cached", "--name-only"]),
        "col/a.yml\n"
    );
    unstage(&col, &["."], &sb.options()).expect("unstage all");
    assert_eq!(sb.git(&repo, &["diff", "--cached", "--name-only"]), "");
}

#[cfg(unix)]
#[test]
fn pathspec_magic_in_a_name_is_literal() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    write(&col, "b.yml", "changed\n");
    write(&col, "*", "star\n");
    write(&col, "sp ace.yml", "s\n");
    write(&col, ":(top)x", "t\n");
    stage(&col, &["*", "sp ace.yml", ":(top)x"], &sb.options()).expect("stage");
    let staged = sb.git(&repo, &["diff", "--cached", "--name-only"]);
    let mut names: Vec<&str> = staged.lines().collect();
    names.sort();
    assert_eq!(names, ["col/*", "col/:(top)x", "col/sp ace.yml"]);
}

#[test]
fn escaping_or_empty_paths_are_malformed_and_run_nothing() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    write(&col, "a.yml", "changed\n");
    let outside = repo.join("other/o.txt");
    let absolute = outside.to_string_lossy().into_owned();
    for bad in ["..", "../other/o.txt", "sub/../../x", "", absolute.as_str()] {
        for result in [
            stage(&col, &["a.yml", bad], &sb.options()).map(drop),
            unstage(&col, &["a.yml", bad], &sb.options()),
        ] {
            assert!(matches!(result, Err(GitError::Malformed(_))), "{bad:?}");
        }
    }
    assert_eq!(sb.git(&repo, &["diff", "--cached", "--name-only"]), "");
}

#[test]
fn no_paths_is_a_no_op_and_a_non_repository_fails() {
    let sb = Sandbox::new();
    let (_repo, col) = committed(&sb);
    stage(&col, &[] as &[&str], &sb.options()).expect("no-op");
    unstage(&col, &[] as &[&str], &sb.options()).expect("no-op");

    let bare = sb.path().join("plain");
    fs::create_dir_all(&bare).unwrap();
    let err = stage(&bare, &["a.yml"], &sb.options()).unwrap_err();
    assert!(matches!(err, GitError::Failed { .. }), "{err:?}");
    let err = unstage(&bare, &["a.yml"], &sb.options()).unwrap_err();
    assert!(matches!(err, GitError::Failed { .. }), "{err:?}");
}

fn commit_err(r: Result<apinata_core::CommitOutcome, CommitError>) -> CommitError {
    r.expect_err("commit must be refused")
}

#[test]
fn an_empty_message_is_refused_before_anything_runs() {
    let sb = Sandbox::new();
    let missing = sb.path().join("does-not-exist");
    for msg in ["", "  \n\t\n"] {
        let err = commit_err(commit(&missing, msg, &sb.options()));
        assert!(matches!(err, CommitError::EmptyMessage), "{err:?}");
    }
}

#[test]
fn nothing_staged_in_the_collection_is_refused() {
    let sb = Sandbox::new();
    let (_repo, col) = committed(&sb);
    let err = commit_err(commit(&col, "msg", &sb.options()));
    assert!(matches!(err, CommitError::NothingStaged), "{err:?}");
    write(&col, "a.yml", "unstaged only\n");
    let err = commit_err(commit(&col, "msg", &sb.options()));
    assert!(matches!(err, CommitError::NothingStaged), "{err:?}");
}

#[test]
fn conflicted_files_are_refused() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    sb.git(&repo, &["checkout", "-q", "-b", "side"]);
    write(&col, "a.yml", "side\n");
    sb.commit_all(&repo, "side");
    sb.git(&repo, &["checkout", "-q", "main"]);
    write(&col, "a.yml", "main\n");
    sb.commit_all(&repo, "main");
    sb.git_fails(&repo, &["merge", "side"]);
    write(&col, "b.yml", "staged\n");
    stage(&col, &["b.yml"], &sb.options()).unwrap();
    let err = commit_err(commit(&col, "msg", &sb.options()));
    assert!(matches!(err, CommitError::Conflicted), "{err:?}");
}

#[test]
fn files_staged_outside_the_collection_are_refused_and_listed() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    write(&col, "a.yml", "mine\n");
    write(&repo, "other/o.txt", "theirs\n");
    sb.git(&repo, &["add", "col/a.yml", "other/o.txt"]);
    match commit_err(commit(&col, "msg", &sb.options())) {
        CommitError::StagedOutside { paths, count } => {
            assert_eq!(paths, [PathBuf::from("other/o.txt")]);
            assert_eq!(count, 1);
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(sb.git(&repo, &["rev-list", "--count", "HEAD"]), "1\n");
}

#[test]
fn a_rename_out_of_the_collection_is_staged_outside() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    sb.git(&repo, &["mv", "col/a.yml", "other/a.yml"]);
    match commit_err(commit(&col, "msg", &sb.options())) {
        CommitError::StagedOutside { paths, .. } => {
            assert_eq!(paths, [PathBuf::from("other/a.yml")]);
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_staged_outside_list_is_capped_at_twenty_with_a_total() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    for i in 0..25 {
        write(&repo, &format!("other/f{i:02}.txt"), "x\n");
    }
    sb.git(&repo, &["add", "other"]);
    match commit_err(commit(&col, "msg", &sb.options())) {
        CommitError::StagedOutside { paths, count } => {
            assert_eq!((paths.len(), count), (20, 25));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_collection_commit_records_only_the_collection() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    write(&col, "a.yml", "changed\n");
    write(&col, "b.yml", "left unstaged\n");
    stage(&col, &["a.yml"], &sb.options()).unwrap();
    let out = commit(&col, "update a\n\nlonger body", &sb.options()).expect("commit");
    assert_eq!(out.subject, "update a");
    assert_eq!(out.short_id, sb.short_head(&repo));
    assert_eq!(
        sb.git(&repo, &["show", "--name-only", "--format=", "HEAD"]),
        "col/a.yml\n"
    );
    assert_eq!(state(&sb, &col, "b.yml"), StageState::Unstaged);
}

#[test]
fn the_first_commit_of_an_unborn_repository_works() {
    let sb = Sandbox::new();
    let repo = sb.repo("r");
    write(&repo, "col/a.yml", "a\n");
    let col = repo.join("col");
    stage(&col, &["."], &sb.options()).unwrap();
    let out = commit(&col, "initial", &sb.options()).expect("commit");
    assert_eq!(out.short_id, sb.short_head(&repo));
}

/// Repository with the config identity of a person; the sandbox sets no identity variables.
fn repo_with_config_identity(sb: &Sandbox) -> (PathBuf, PathBuf) {
    assert_no_ambient_identity();
    let (repo, col) = committed_without_env_identity(sb);
    sb.git(&repo, &["config", "user.name", "Repo Person"]);
    sb.git(&repo, &["config", "user.email", "repo@example.com"]);
    (repo, col)
}

/// `committed` for a sandbox that has no identity variables: the base commit gets an
/// identity from a throwaway config that is removed again afterwards.
fn committed_without_env_identity(sb: &Sandbox) -> (PathBuf, PathBuf) {
    let repo = sb.repo("r");
    for name in ["a", "b"] {
        write(&repo, &format!("col/{name}.yml"), &format!("{name}\n"));
    }
    sb.git(&repo, &["config", "user.name", "Base"]);
    sb.git(&repo, &["config", "user.email", "base@example.com"]);
    sb.commit_all(&repo, "base");
    sb.git(&repo, &["config", "--unset", "user.name"]);
    sb.git(&repo, &["config", "--unset", "user.email"]);
    let col = repo.join("col");
    (repo, col)
}

#[test]
fn the_message_is_stored_as_git_cleans_it_with_no_trailer() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    write(&col, "a.yml", "changed\n");
    stage(&col, &["a.yml"], &sb.options()).unwrap();
    let out = commit(&col, "-fix: x  \n# keep this  \n\n\n", &sb.options()).expect("commit");
    assert_eq!(out.subject, "-fix: x");
    let raw = sb.git(&repo, &["cat-file", "commit", "HEAD"]);
    let body = raw.split_once("\n\n").expect("body").1;
    assert_eq!(body, "-fix: x\n# keep this\n");
    assert!(!raw.contains("Signed-off-by") && !raw.contains("Co-authored-by"));
}

#[test]
fn the_author_is_the_repo_config_identity() {
    let sb = Sandbox::without_identity();
    let (repo, col) = repo_with_config_identity(&sb);
    write(&col, "a.yml", "changed\n");
    stage(&col, &["a.yml"], &sb.options()).unwrap();
    commit(&col, "msg", &sb.options()).expect("commit");
    assert_eq!(
        sb.git(&repo, &["log", "-1", "--format=%an <%ae> | %cn <%ce>"]),
        "Repo Person <repo@example.com> | Repo Person <repo@example.com>\n"
    );
}

#[test]
fn no_identity_is_refused_and_commits_nothing() {
    let sb = Sandbox::without_identity();
    assert_no_ambient_identity();
    let (repo, col) = committed_without_env_identity(&sb);
    write(&col, "a.yml", "changed\n");
    stage(&col, &["a.yml"], &sb.options()).unwrap();
    match commit_err(commit(&col, "msg", &sb.options())) {
        CommitError::NoIdentity => {}
        other => panic!("{other:?}"),
    }
    assert_eq!(sb.git(&repo, &["rev-list", "--count", "HEAD"]), "1\n");
}

#[cfg(unix)]
fn hook(repo: &Path, name: &str, body: &str) {
    // A child shell writes the script so no descriptor of this process is open on it when
    // another test forks (ETXTBSY), as `Sandbox::fake_git` does.
    let path = repo.join(".git/hooks").join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let status = std::process::Command::new("sh")
        .arg("-c")
        .arg("printf '%s\\n' \"$1\" > \"$2\" && chmod 755 \"$2\"")
        .arg("sh")
        .arg(format!("#!/bin/sh\n{body}"))
        .arg(&path)
        .status()
        .expect("sh runs");
    assert!(status.success(), "hook written");
}

#[cfg(unix)]
#[test]
fn a_failing_pre_commit_hook_blocks_the_commit_and_its_output_is_returned() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    hook(
        &repo,
        "pre-commit",
        "echo 'lint says no' >&2\necho 'to stdout'\nexit 1",
    );
    write(&col, "a.yml", "changed\n");
    stage(&col, &["a.yml"], &sb.options()).unwrap();
    match commit_err(commit(&col, "msg", &sb.options())) {
        CommitError::Failed { output } => {
            assert!(
                output.contains("lint says no") && output.contains("to stdout"),
                "{output}"
            );
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(sb.git(&repo, &["rev-list", "--count", "HEAD"]), "1\n");
    assert_eq!(state(&sb, &col, "a.yml"), StageState::Staged);
}

#[cfg(unix)]
#[test]
fn a_passing_commit_msg_hook_runs_and_the_commit_lands() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    hook(&repo, "commit-msg", ": > .git/commit-msg-ran");
    write(&col, "a.yml", "changed\n");
    stage(&col, &["a.yml"], &sb.options()).unwrap();
    commit(&col, "msg", &sb.options()).expect("commit");
    assert!(repo.join(".git/commit-msg-ran").exists());
    assert_eq!(sb.git(&repo, &["rev-list", "--count", "HEAD"]), "2\n");
}

#[cfg(unix)]
#[test]
fn a_held_index_lock_is_busy_naming_the_lock() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    write(&col, "a.yml", "changed\n");
    stage(&col, &["a.yml"], &sb.options()).unwrap();
    let held = repo.join(".git/index.lock");
    fs::write(&held, "").unwrap();
    match commit_err(commit(&col, "msg", &sb.options())) {
        CommitError::Git(GitError::Busy { lock }) => {
            assert_eq!(lock.canonicalize().unwrap(), held.canonicalize().unwrap())
        }
        other => panic!("{other:?}"),
    }
    assert!(held.exists(), "the lock was deleted");
}

#[cfg(unix)]
#[test]
fn a_held_head_lock_is_busy_and_commits_nothing() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    write(&col, "a.yml", "changed\n");
    stage(&col, &["a.yml"], &sb.options()).unwrap();
    let held = repo.join(".git/HEAD.lock");
    fs::write(&held, "").unwrap();
    match commit_err(commit(&col, "msg", &sb.options())) {
        CommitError::Git(GitError::Busy { lock }) => {
            assert_eq!(lock.canonicalize().unwrap(), held.canonicalize().unwrap())
        }
        other => panic!("{other:?}"),
    }
    assert!(held.exists(), "the lock was deleted");
    assert_eq!(sb.git(&repo, &["rev-list", "--count", "HEAD"]), "1\n");
}

#[cfg(unix)]
mod pipes {
    use super::*;
    use std::process::Command;
    use std::sync::mpsc::channel;
    use std::thread;
    use std::time::Duration;

    fn pipe_over(path: &Path) {
        let _ = fs::remove_file(path);
        let made = Command::new("mkfifo").arg(path).status().expect("mkfifo");
        assert!(made.success(), "mkfifo failed");
    }

    // Runs `job` on its own thread and fails the test if it outlives `limit`. Before failing it
    // opens `pipe` read-write until the job ends, so each git stuck opening the pipe reads end of
    // file at once and none outlives the sandbox.
    fn bounded<T: Send + 'static>(
        pipe: &Path,
        limit: Duration,
        job: impl FnOnce() -> T + Send + 'static,
    ) -> T {
        let (done, got) = channel();
        thread::spawn(move || {
            let _ = done.send(job());
        });
        if let Ok(value) = got.recv_timeout(limit) {
            return value;
        }
        for _ in 0..600 {
            drop(fs::OpenOptions::new().read(true).write(true).open(pipe));
            if got.recv_timeout(Duration::from_millis(100)).is_ok() {
                break;
            }
        }
        panic!(
            "the job outlived {limit:?} with a pipe at {}",
            pipe.display()
        );
    }

    // A commit under a limit past anything its own timeouts allow.
    fn commit_bounded(
        col: &Path,
        pipe: &Path,
        options: GitOptions,
    ) -> Result<CommitOutcome, CommitError> {
        let col = col.to_path_buf();
        bounded(pipe, Duration::from_secs(30), move || {
            commit(&col, "m", &options)
        })
    }

    #[test]
    fn a_pipe_over_a_staged_file_commits_the_staged_copy() {
        let sb = Sandbox::new();
        let (repo, col) = committed(&sb);
        write(&col, "a.yml", "staged\n");
        stage(&col, &["a.yml"], &sb.options()).expect("stage");
        let pipe = col.join("a.yml");
        pipe_over(&pipe);
        commit_bounded(&col, &pipe, sb.options()).expect("commits");
        assert_eq!(sb.git(&repo, &["show", "HEAD:col/a.yml"]), "staged\n");
    }

    #[test]
    fn a_pipe_git_itself_opens_ends_a_commit_at_the_time_limit() {
        let sb = Sandbox::new();
        let (repo, col) = committed(&sb);
        write(&col, "a.yml", "staged\n");
        stage(&col, &["a.yml"], &sb.options()).expect("stage");
        // Git opens attributes only to read a file's content, which it does when the stat no
        // longer matches the index; without this a slow stage leaves nothing to read.
        let moved = std::time::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
        fs::File::options()
            .write(true)
            .open(col.join("a.yml"))
            .and_then(|f| f.set_modified(moved))
            .expect("move the mtime");
        let pipe = repo.join(".gitattributes");
        pipe_over(&pipe);
        let options = sb.options().timeout(Duration::from_secs(2));
        let error = commit_bounded(&col, &pipe, options).expect_err("git waits on the pipe");
        assert!(
            matches!(error, CommitError::Git(GitError::Timeout)),
            "{error}"
        );
        assert_eq!(
            error.to_string(),
            "git did not finish within the time limit"
        );
        assert!(
            !repo.join(".git/index.lock").exists(),
            "index.lock left behind"
        );
    }

    // Git waits on a pipe where it reads attributes or ignore rules; the stage ends at the
    // configured limit, not the longer one a write is given.
    fn stage_under_a_pipe(rel: &str) -> Result<Staged, GitError> {
        let sb = Sandbox::new();
        let (repo, col) = committed(&sb);
        write(&col, "a.yml", "changed\n");
        let pipe = repo.join(rel);
        pipe_over(&pipe);
        let options = sb.options().timeout(Duration::from_secs(1));
        bounded(&pipe, Duration::from_secs(15), move || {
            stage(&col, &["a.yml"], &options)
        })
    }

    #[test]
    fn staging_under_a_pipe_gitattributes_ends_at_the_time_limit() {
        let error = stage_under_a_pipe(".gitattributes").expect_err("git waits on the pipe");
        assert!(matches!(error, GitError::Timeout), "{error}");
    }

    #[test]
    fn staging_under_a_pipe_gitignore_ends_at_the_time_limit() {
        let error = stage_under_a_pipe(".gitignore").expect_err("git waits on the pipe");
        assert!(matches!(error, GitError::Timeout), "{error}");
    }

    #[test]
    fn staging_under_a_pipe_info_exclude_or_attributes_ends_at_the_time_limit() {
        for rel in [".git/info/exclude", ".git/info/attributes"] {
            let error = stage_under_a_pipe(rel).expect_err("git waits on the pipe");
            assert!(matches!(error, GitError::Timeout), "{rel}: {error}");
        }
    }

    // Staging a directory walks it, so a pipe in a folder below the path counts too.
    #[test]
    fn staging_a_folder_with_a_pipe_gitignore_below_ends_at_the_time_limit() {
        let sb = Sandbox::new();
        let (_repo, col) = committed(&sb);
        write(&col, "d/e/b.yml", "new\n");
        let pipe = col.join("d/e/.gitignore");
        pipe_over(&pipe);
        let options = sb.options().timeout(Duration::from_secs(1));
        let staged = bounded(&pipe, Duration::from_secs(15), move || {
            stage(&col, &["."], &options)
        });
        let error = staged.expect_err("git waits on the pipe");
        assert!(matches!(error, GitError::Timeout), "{error}");
    }

    #[test]
    fn staging_a_folder_with_a_pipe_gitattributes_below_ends_at_the_time_limit() {
        let sb = Sandbox::new();
        let (_repo, col) = committed(&sb);
        write(&col, "d/e/b.yml", "new\n");
        let pipe = col.join("d/e/.gitattributes");
        pipe_over(&pipe);
        let options = sb.options().timeout(Duration::from_secs(1));
        let staged = bounded(&pipe, Duration::from_secs(15), move || {
            stage(&col, &["d"], &options)
        });
        let error = staged.expect_err("git waits on the pipe");
        assert!(matches!(error, GitError::Timeout), "{error}");
    }

    // The probes read rules without running filters, so a clean filter slower than the
    // caller's limit runs only in the write, under its longer floor.
    #[test]
    fn a_clean_filter_slower_than_the_limit_still_stages() {
        let sb = Sandbox::new();
        let (repo, col) = committed(&sb);
        sb.git(&repo, &["config", "filter.slow.clean", "sleep 2; cat"]);
        write(&repo, ".gitattributes", "*.yml filter=slow\n");
        write(&col, "a.yml", "changed\n");
        let options = sb.options().timeout(Duration::from_secs(1));
        stage(&col, &["a.yml"], &options).expect("the write's floor covers the filter");
        assert_eq!(
            sb.git(&repo, &["diff", "--cached", "--name-only"]),
            "col/a.yml\n"
        );
    }

    #[test]
    fn staging_a_pipe_over_a_tracked_file_says_git_refused() {
        let sb = Sandbox::new();
        let (_repo, col) = committed(&sb);
        let pipe = col.join("a.yml");
        pipe_over(&pipe);
        let options = sb.options();
        let staged = bounded(&pipe, Duration::from_secs(30), move || {
            stage(&col, &["a.yml"], &options)
        });
        let error = staged.expect_err("git refuses a pipe");
        assert!(
            error.to_string().contains("can only add regular files"),
            "{error}"
        );
    }
}

// Writes held past their time limit by a slow hook or filter, stopped on Windows. Git for
// Windows runs both with its bundled sh; a write's limit is never under 120 seconds.
#[cfg(windows)]
mod windows_stop {
    use super::*;
    use crate::git_branch::cloned;
    use crate::git_sync::advance;
    use crate::git_sync_edges::cancel_when;
    use apinata_core::{SyncError, pull};
    use std::process::Command;
    use std::thread;
    use std::time::{Duration, Instant};

    /// The least limit a write gets, and the grace the stop gives before it kills.
    const WRITE_LIMIT: Duration = Duration::from_secs(120);
    const GRACE: Duration = Duration::from_secs(2);
    /// Covers the preflight calls and both lock lookups on a slow runner.
    const MARGIN: Duration = Duration::from_secs(20);

    /// The pids of every running process named `image`, through `tasklist`.
    fn pids_of(image: &str) -> Vec<u32> {
        let out = Command::new("tasklist")
            .args(["/FI", &format!("IMAGENAME eq {image}"), "/FO", "CSV", "/NH"])
            .output()
            .expect("tasklist runs");
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .filter_map(|line| line.split("\",\"").nth(1)?.parse().ok())
            .collect()
    }

    /// Polls up to 5 s for every process named `image` with a pid in `pids` to be gone.
    fn all_gone(image: &str, pids: &[u32]) -> bool {
        (0..100).any(|_| {
            thread::sleep(Duration::from_millis(50));
            !pids_of(image).iter().any(|p| pids.contains(p))
        })
    }

    // A plain commit has released index.lock before its hooks run, but git add holds it while
    // a clean filter runs, so a slow filter keeps the lock taken until the stop.
    #[test]
    fn a_write_held_past_its_limit_leaves_no_index_lock_after_the_gentle_stop() {
        let sb = Sandbox::new();
        let (repo, col) = committed(&sb);
        sb.git(&repo, &["config", "filter.slow.clean", "sleep 600"]);
        write(&repo, ".gitattributes", "*.yml filter=slow\n");
        write(&col, "a.yml", "changed\n");
        let started = Instant::now();
        let error =
            stage(&col, &["a.yml"], &sb.options()).expect_err("the filter outlives the limit");
        assert!(matches!(error, GitError::Timeout), "{error}");
        assert!(
            started.elapsed() < WRITE_LIMIT + GRACE + MARGIN,
            "took {:?}",
            started.elapsed()
        );
        assert!(
            !repo.join(".git/index.lock").exists(),
            "index.lock left behind"
        );
    }

    /// Every `*.lock` file under `dir`, at any depth.
    fn locks_under(dir: &Path) -> Vec<PathBuf> {
        let mut found = Vec::new();
        for entry in fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                found.extend(locks_under(&path));
            } else if path.extension().is_some_and(|e| e == "lock") {
                found.push(path);
            }
        }
        found
    }

    // Fetch holds its ref locks while the reference-transaction hook sees "prepared", so a hook
    // that sleeps there keeps them taken until the cancel, at a moment the test can wait for.
    #[test]
    fn a_fetch_cancelled_while_it_holds_ref_locks_leaves_no_lock() {
        let sb = Sandbox::new();
        let root = cloned(&sb);
        advance(&sb, "c.txt");
        let marker = sb.path().join("prepared");
        let hook = format!(
            "#!/bin/sh\nif [ \"$1\" = prepared ]; then : > '{}'; sleep 600; fi\n",
            marker.display().to_string().replace('\\', "/")
        );
        write(&root, ".git/hooks/reference-transaction", &hook);
        let r = cancel_when(&marker, |cancel| pull(&root, cancel, &sb.options()));
        assert!(matches!(r, Err(SyncError::Cancelled)), "{r:?}");
        let left = locks_under(&root.join(".git"));
        assert!(left.is_empty(), "locks left behind: {left:?}");
    }

    // A 32-bit process cannot take the gentle stop from this 64-bit one, so it stands for a
    // child that ignores it: it must outlive the grace and still be killed.
    #[test]
    fn a_child_that_ignores_the_gentle_stop_is_killed_after_the_grace() {
        let root = std::env::var("SystemRoot").expect("SystemRoot is set");
        let ping = Path::new(&root).join("SysWOW64").join("PING.EXE");
        assert!(ping.is_file(), "no 32-bit ping at {}", ping.display());
        let before = pids_of("PING.EXE");
        let sb = Sandbox::new();
        let (repo, col) = committed(&sb);
        write(&col, "a.yml", "staged\n");
        stage(&col, &["a.yml"], &sb.options()).expect("stage");
        let hook = format!(
            "#!/bin/sh\n'{}' -n 600 127.0.0.1 > /dev/null &\nwait\n",
            ping.display().to_string().replace('\\', "/")
        );
        write(&repo, ".git/hooks/pre-commit", &hook);
        let options = sb.options();
        let started = Instant::now();
        let job = thread::spawn(move || commit(&col, "m", &options));

        let mut stubborn = Vec::new();
        for _ in 0..600 {
            stubborn = pids_of("PING.EXE");
            stubborn.retain(|p| !before.contains(p));
            if !stubborn.is_empty() || job.is_finished() {
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
        assert!(!stubborn.is_empty(), "the hook's ping never started");
        let error = job
            .join()
            .expect("the commit thread ran")
            .expect_err("the hook outlives the limit");
        let took = started.elapsed();
        assert!(
            matches!(
                error,
                CommitError::Timeout | CommitError::Git(GitError::Busy { .. })
            ),
            "{error}"
        );
        assert!(
            took >= WRITE_LIMIT + GRACE,
            "stopped before the grace ended: {took:?}"
        );
        assert!(took < WRITE_LIMIT + GRACE + MARGIN, "took {took:?}");
        assert!(
            all_gone("PING.EXE", &stubborn),
            "the stubborn child survived"
        );
    }
}

/// Leaves each of `files` in `col` unmerged: both sides of a merge changed or added it.
fn conflict_in(sb: &Sandbox, repo: &Path, col: &Path, files: &[&str]) {
    let all = |text: &str| files.iter().for_each(|f| write(col, f, text));
    sb.git(repo, &["checkout", "-q", "-b", "side"]);
    all("side\n");
    sb.commit_all(repo, "side");
    sb.git(repo, &["checkout", "-q", "main"]);
    all("main\n");
    sb.commit_all(repo, "main");
    sb.git_fails(repo, &["merge", "side"]);
}

/// The files of `col` that git lists as unmerged.
fn unmerged(sb: &Sandbox, col: &Path) -> Vec<String> {
    let listed = sb.git(col, &["ls-files", "-u"]);
    let mut files: Vec<String> = listed
        .lines()
        .map(|line| line.split_once('\t').expect("a path").1.to_owned())
        .collect();
    files.dedup();
    files
}

/// The files of `col` with something staged, conflicts aside.
fn staged(sb: &Sandbox, col: &Path) -> Vec<String> {
    let args = [
        "diff",
        "--cached",
        "--name-only",
        "--no-renames",
        "--relative",
        "--diff-filter=AMD",
    ];
    sb.git(col, &args).lines().map(str::to_owned).collect()
}

fn paths(names: &[&str]) -> Vec<PathBuf> {
    names.iter().map(PathBuf::from).collect()
}

#[test]
fn staging_a_folder_leaves_conflicts_out_and_names_them() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    conflict_in(&sb, &repo, &col, &["a.yml", "sub/x.yml"]);
    write(&col, "b.yml", "changed\n");
    fs::remove_file(col.join("c.yml")).unwrap();
    write(&col, "sub/new.yml", "new\n");
    let left = stage(&col, &["."], &sb.options()).expect("stage").conflicts;
    assert_eq!(left, paths(&["a.yml", "sub/x.yml"]));
    assert_eq!(unmerged(&sb, &col), ["a.yml", "sub/x.yml"]);
    assert_eq!(staged(&sb, &col), ["b.yml", "c.yml", "sub/new.yml"]);
    let err = commit_err(commit(&col, "msg", &sb.options()));
    assert!(matches!(err, CommitError::Conflicted), "{err:?}");
}

#[test]
fn a_folder_with_nothing_but_a_conflict_stages_nothing() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    conflict_in(&sb, &repo, &col, &["sub/x.yml"]);
    let left = stage(&col, &["sub"], &sb.options())
        .expect("stage")
        .conflicts;
    assert_eq!(left, paths(&["sub/x.yml"]));
    assert_eq!(unmerged(&sb, &col), ["sub/x.yml"]);
    assert_eq!(staged(&sb, &col), [""; 0]);
}

#[test]
fn staging_a_conflicted_file_by_name_resolves_it() {
    for named in [vec!["a.yml"], vec!["./a.yml"], vec![".", "a.yml"]] {
        let sb = Sandbox::new();
        let (repo, col) = committed(&sb);
        conflict_in(&sb, &repo, &col, &["a.yml"]);
        write(&col, "a.yml", "both\n");
        let left = stage(&col, &named, &sb.options()).expect("stage").conflicts;
        assert_eq!(left, paths(&[]), "{named:?}");
        assert_eq!(unmerged(&sb, &col), [""; 0], "{named:?}");
        assert_eq!(staged(&sb, &col), ["a.yml"], "{named:?}");
    }
}

#[test]
fn a_conflicted_deletion_is_skipped_in_bulk_and_staged_by_name() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    conflict_in(&sb, &repo, &col, &["d.yml"]);
    fs::remove_file(col.join("d.yml")).unwrap();
    let left = stage(&col, &["."], &sb.options())
        .expect("in bulk")
        .conflicts;
    assert_eq!(left, paths(&["d.yml"]));
    assert_eq!(unmerged(&sb, &col), ["d.yml"]);
    let left = stage(&col, &["d.yml"], &sb.options())
        .expect("by name")
        .conflicts;
    assert_eq!(left, paths(&[]));
    assert_eq!(unmerged(&sb, &col), [""; 0]);
    assert_eq!(staged(&sb, &col), ["d.yml"]);
}

#[test]
fn a_name_with_glob_characters_is_skipped_literally() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    conflict_in(&sb, &repo, &col, &["x[1].yml"]);
    write(&col, "x1.yml", "new\n");
    let left = stage(&col, &["."], &sb.options()).expect("stage").conflicts;
    assert_eq!(left, paths(&["x[1].yml"]));
    assert_eq!(unmerged(&sb, &col), ["x[1].yml"]);
    assert_eq!(staged(&sb, &col), ["x1.yml"]);
}

#[test]
fn a_missing_path_beside_a_conflict_stages_nothing() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    conflict_in(&sb, &repo, &col, &["a.yml"]);
    write(&col, "b.yml", "changed\n");
    let err = stage(&col, &[".", "typo.yml"], &sb.options()).unwrap_err();
    assert!(err.to_string().contains("typo.yml"), "{err}");
    assert_eq!(unmerged(&sb, &col), ["a.yml"]);
    assert_eq!(staged(&sb, &col), [""; 0]);
}

#[test]
fn conflicts_under_lists_only_what_a_folder_holds() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    conflict_in(&sb, &repo, &col, &["a.yml", "sub/x.yml"]);
    let cases: [(&[&str], &[&str]); 6] = [
        (&["."], &["a.yml", "sub/x.yml"]),
        (&["sub"], &["sub/x.yml"]),
        (&[".", "a.yml"], &["sub/x.yml"]),
        (&["a.yml"], &[]),
        (&["su", "b.yml"], &[]),
        (&[], &[]),
    ];
    for (given, want) in cases {
        let got = conflicts_under(&col, given, &sb.options()).expect("conflicts");
        assert_eq!(got, paths(want), "{given:?}");
    }
    let bad = conflicts_under(&col, &["../other"], &sb.options());
    assert!(matches!(bad, Err(GitError::Malformed(_))), "{bad:?}");
}

#[cfg(unix)]
#[test]
fn a_link_over_a_conflict_is_left_out() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    conflict_in(&sb, &repo, &col, &["sub/x.yml"]);
    fs::remove_dir_all(col.join("sub")).unwrap();
    write(&col, "real/x.yml", "elsewhere\n");
    std::os::unix::fs::symlink("real", col.join("sub")).unwrap();
    let left = stage(&col, &["."], &sb.options()).expect("stage").conflicts;
    assert_eq!(left, paths(&["sub/x.yml"]));
    assert_eq!(unmerged(&sb, &col), ["sub/x.yml"]);
    assert_eq!(staged(&sb, &col), ["real/x.yml"]);
}

#[test]
fn a_tracked_file_in_an_ignored_folder_stages_beside_a_conflict() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    write(&col, "ig/t.yml", "t\n");
    write(&col, "ig/gone.yml", "gone\n");
    write(&col, ".gitignore", "ig/\n");
    sb.git(&col, &["add", "-f", "ig"]);
    sb.commit_all(&repo, "ignored folder");
    conflict_in(&sb, &repo, &col, &["a.yml"]);
    write(&col, "ig/t.yml", "changed\n");
    fs::remove_file(col.join("ig/gone.yml")).unwrap();
    write(&col, "ig/.env", "KEY=secret\n");
    write(&col, "new.yml", "new\n");
    let left = stage(&col, &["."], &sb.options()).expect("stage").conflicts;
    assert_eq!(left, paths(&["a.yml"]));
    assert_eq!(unmerged(&sb, &col), ["a.yml"]);
    assert_eq!(staged(&sb, &col), ["ig/gone.yml", "ig/t.yml", "new.yml"]);
}

// The wrapped git ignores `.env` right after it listed the untracked files.
#[cfg(unix)]
#[test]
fn a_file_ignored_after_the_listing_is_not_forced_in() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    conflict_in(&sb, &repo, &col, &["a.yml"]);
    write(&col, "b.yml", "changed\n");
    write(&col, ".env", "KEY=secret\n");
    let git = git_support::real_git();
    let body = format!(
        "#!/bin/sh\ncase \"$*\" in *'ls-files -z -o'*) '{git}' \"$@\"; rc=$?; \
         echo .env > '{rules}'; exit $rc ;; esac\nexec '{git}' \"$@\"\n",
        git = git.display(),
        rules = col.join(".gitignore").display()
    );
    let bin = sb.fake_git("late-rule", &body);
    let options = sb.options().env("PATH", git_support::path_with(&bin));
    let err = stage(&col, &["."], &options).unwrap_err();
    assert!(err.to_string().contains("ignored"), "{err}");
    assert_eq!(sb.git(&col, &["ls-files", ".env"]), "");
    assert_eq!(unmerged(&sb, &col), ["a.yml"]);
    // The tracked files went in before; the same call again completes the work.
    assert_eq!(staged(&sb, &col), ["b.yml"]);
    let left = stage(&col, &["."], &sb.options()).expect("again").conflicts;
    assert_eq!(left, paths(&["a.yml"]));
    assert_eq!(staged(&sb, &col), [".gitignore", "b.yml"]);
}

// Only Linux file systems surely take such a name.
#[cfg(target_os = "linux")]
#[test]
fn a_conflict_whose_name_is_not_utf8_is_left_out_and_can_be_named() {
    use std::os::unix::ffi::OsStrExt as _;
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    let odd = Path::new(std::ffi::OsStr::from_bytes(b"n\xff.yml"));
    sb.git(&repo, &["checkout", "-q", "-b", "side"]);
    fs::write(col.join(odd), "side\n").unwrap();
    sb.commit_all(&repo, "side");
    sb.git(&repo, &["checkout", "-q", "main"]);
    fs::write(col.join(odd), "main\n").unwrap();
    sb.commit_all(&repo, "main");
    sb.git_fails(&repo, &["merge", "side"]);
    write(&col, "b.yml", "changed\n");
    let left = stage(&col, &["."], &sb.options())
        .expect("in bulk")
        .conflicts;
    assert_eq!(left, [odd.to_path_buf()]);
    assert_eq!(staged(&sb, &col), ["b.yml"]);
    let left = stage(&col, &[odd], &sb.options())
        .expect("by name")
        .conflicts;
    assert_eq!(left, paths(&[]));
    assert_eq!(sb.git(&col, &["ls-files", "-u"]), "");
}

#[test]
fn unstaging_everything_keeps_conflicts_open() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    conflict_in(&sb, &repo, &col, &["a.yml", "sub/x.yml"]);
    write(&col, "b.yml", "changed\n");
    write(&col, "sub/new.yml", "new\n");
    sb.git(&col, &["add", "b.yml", "sub/new.yml"]);
    sb.git(&col, &["mv", "c.yml", "c2.yml"]);
    assert_eq!(
        staged(&sb, &col),
        ["b.yml", "c.yml", "c2.yml", "sub/new.yml"]
    );
    unstage(&col, &["."], &sb.options()).expect("unstage");
    assert_eq!(staged(&sb, &col), [""; 0]);
    assert_eq!(unmerged(&sb, &col), ["a.yml", "sub/x.yml"]);
}

#[test]
fn unstaging_a_conflicted_file_by_name_changes_nothing() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    conflict_in(&sb, &repo, &col, &["a.yml"]);
    write(&col, "b.yml", "changed\n");
    sb.git(&col, &["add", "b.yml"]);
    unstage(&col, &["a.yml"], &sb.options()).expect("nothing to do");
    assert_eq!(unmerged(&sb, &col), ["a.yml"]);
    assert_eq!(staged(&sb, &col), ["b.yml"]);
    unstage(&col, &["a.yml", "b.yml"], &sb.options()).expect("the other one");
    assert_eq!(unmerged(&sb, &col), ["a.yml"]);
    assert_eq!(staged(&sb, &col), [""; 0]);
}

#[test]
fn unstaging_everything_beside_a_conflict_takes_a_hidden_submodule_too() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    conflict_in(&sb, &repo, &col, &["a.yml"]);
    sb.git(&repo, &["config", "diff.ignoreSubmodules", "all"]);
    let head = sb.git(&repo, &["rev-parse", "HEAD"]);
    let link = format!("160000,{},col/module", head.trim());
    sb.git(&repo, &["update-index", "--add", "--cacheinfo", &link]);
    unstage(&col, &["."], &sb.options()).expect("unstage");
    assert_eq!(sb.git(&col, &["ls-files", "module"]), "");
    assert_eq!(unmerged(&sb, &col), ["a.yml"]);
}

#[test]
fn the_refusal_names_the_first_conflict_and_counts_the_rest() {
    assert_eq!(conflict_refusal(&[]), None);
    let text = |names: &[&str]| conflict_refusal(&paths(names)).expect("a refusal");
    assert_eq!(
        text(&["a.yml"]),
        "a.yml still has a conflict from git, so nothing was staged or committed. Resolve it, \
         then commit it by its own name."
    );
    assert_eq!(
        text(&["a.yml", "b.yml"]),
        "a.yml and 1 more file still have conflicts from git, so nothing was staged or \
         committed. Resolve them, then name each file."
    );
    assert_eq!(
        text(&["a.yml", "b.yml", "c.yml"]),
        "a.yml and 2 more files still have conflicts from git, so nothing was staged or \
         committed. Resolve them, then name each file."
    );
}

/// A folder name in composed form, and the same name decomposed.
#[cfg(unix)]
const SPELLINGS: [&str; 2] = ["For\u{e5}r", "Fora\u{30a}r"];

/// A git that composes its arguments but not its stdin, as git on macOS does.
#[cfg(unix)]
fn composing(sb: &Sandbox) -> GitOptions {
    let [composed, decomposed] = SPELLINGS;
    let body = format!(
        "#!/bin/sh\nfor a; do\n  shift\n  case \"$a\" in *{decomposed}*) \
         a=$(printf '%s' \"$a\" | sed 's/{decomposed}/{composed}/g') ;; esac\n  \
         set -- \"$@\" \"$a\"\ndone\nexec '{}' \"$@\"\n",
        git_support::real_git().display()
    );
    let bin = sb.fake_git("composing", &body);
    sb.options().env("PATH", git_support::path_with(&bin))
}

#[cfg(unix)]
#[test]
fn conflicts_under_finds_a_folder_given_in_decomposed_spelling() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    let [composed, decomposed] = SPELLINGS;
    let file = format!("{composed}/x.yml");
    conflict_in(&sb, &repo, &col, &[&file]);
    let found = conflicts_under(&col, &[decomposed], &composing(&sb)).expect("conflicts");
    assert_eq!(found, paths(&[&file]));
}

#[cfg(unix)]
#[test]
fn staging_a_folder_in_decomposed_spelling_keeps_its_conflict_open() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    let [composed, decomposed] = SPELLINGS;
    conflict_in(&sb, &repo, &col, &[&format!("{composed}/x.yml")]);
    write(&col, &format!("{composed}/new.yml"), "new\n");
    let index = sb.git(&col, &["ls-files", "-s"]);
    let result = stage(&col, &[decomposed], &composing(&sb));
    assert_eq!(sb.git(&col, &["ls-files", "-s"]), index);
    let err = result.expect_err("git does not know the name").to_string();
    assert!(err.contains("did not match"), "{err}");
}

#[cfg(unix)]
#[test]
fn a_decomposed_folder_under_a_link_keeps_its_conflict_open() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    let [composed, decomposed] = SPELLINGS;
    let file = format!("sub/{composed}/x.yml");
    conflict_in(&sb, &repo, &col, &[&file]);
    fs::rename(col.join("sub"), col.join("real")).unwrap();
    std::os::unix::fs::symlink("real", col.join("sub")).unwrap();
    let index = sb.git(&col, &["ls-files", "-s"]);
    let given = format!("sub/{decomposed}");
    let left = stage(&col, &[&given], &composing(&sb))
        .expect("stage")
        .conflicts;
    assert_eq!(sb.git(&col, &["ls-files", "-s"]), index);
    assert_eq!(left, paths(&[&file]));
}
