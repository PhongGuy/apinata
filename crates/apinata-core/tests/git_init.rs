//! `init_check` and `init_repo` on sandbox directories: a plain folder becomes an unborn
//! repository with `.env` ignored, and every refusal writes nothing.

use crate::git_support;

use std::fs;
use std::path::{Path, PathBuf};

use apinata_core::{
    GitOptions, GitState, InitCheck, InitError, collection_status_with, init_check, init_repo,
};
use git_support::{Sandbox, path_with, real_git, write};

/// The sandbox options with the system config switched off as well.
fn options(sb: &Sandbox) -> GitOptions {
    sb.options().env("GIT_CONFIG_NOSYSTEM", "1")
}

/// A plain folder `name` in the sandbox, outside any repository.
fn plain(sb: &Sandbox, name: &str) -> PathBuf {
    let dir = sb.path().join(name);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn head_ref(sb: &Sandbox, root: &Path) -> String {
    sb.git(root, &["symbolic-ref", "HEAD"]).trim().to_owned()
}

/// The names in `dir`, sorted, so a refusal can be shown to have written nothing.
fn listing(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn refused(result: Result<apinata_core::Initialized, InitError>) -> InitCheck {
    match result {
        Err(InitError::Refused(why)) => why,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[test]
fn a_plain_folder_becomes_an_unborn_repository_on_main() {
    let sb = Sandbox::new();
    let root = plain(&sb, "col");
    assert_eq!(init_check(&root, &options(&sb)).unwrap(), InitCheck::Ready);
    let done = init_repo(&root, &options(&sb)).expect("init runs");
    assert!(done.gitignore_added);
    assert_eq!(
        fs::read_to_string(root.join(".gitignore")).unwrap(),
        ".env\n"
    );
    assert_eq!(head_ref(&sb, &root), "refs/heads/main");
    sb.git_fails(&root, &["rev-parse", "--verify", "-q", "HEAD"]);
    assert!(matches!(
        collection_status_with(&root, &options(&sb)).unwrap(),
        GitState::Repo(_)
    ));
}

#[test]
fn a_configured_default_branch_is_honoured() {
    let sb = Sandbox::new();
    let root = plain(&sb, "col");
    let config = sb.path().join("branch.gitconfig");
    fs::write(&config, "[init]\n\tdefaultBranch = trunk\n").unwrap();
    let opts = options(&sb).env("GIT_CONFIG_GLOBAL", &config);
    init_repo(&root, &opts).expect("init runs");
    assert_eq!(head_ref(&sb, &root), "refs/heads/trunk");
}

#[test]
fn a_crlf_gitignore_gets_the_line_in_its_own_endings() {
    let sb = Sandbox::new();
    let root = plain(&sb, "col");
    write(&root, ".gitignore", "node_modules\r\n");
    let done = init_repo(&root, &options(&sb)).expect("init runs");
    assert!(done.gitignore_added);
    assert_eq!(
        fs::read_to_string(root.join(".gitignore")).unwrap(),
        "node_modules\r\n.env\r\n"
    );
}

#[test]
fn a_gitignore_already_naming_dotenv_keeps_its_bytes() {
    let sb = Sandbox::new();
    let root = plain(&sb, "col");
    write(&root, ".gitignore", "target\n/.env");
    let done = init_repo(&root, &options(&sb)).expect("init runs");
    assert!(!done.gitignore_added);
    assert_eq!(
        fs::read_to_string(root.join(".gitignore")).unwrap(),
        "target\n/.env"
    );
}

#[test]
fn a_folder_inside_a_repository_is_refused_and_untouched() {
    let sb = Sandbox::new();
    let repo = sb.repo("r");
    let root = repo.join("col");
    fs::create_dir_all(&root).unwrap();
    assert_eq!(
        init_check(&root, &options(&sb)).unwrap(),
        InitCheck::InsideRepo
    );
    assert_eq!(
        refused(init_repo(&root, &options(&sb))),
        InitCheck::InsideRepo
    );
    assert!(listing(&root).is_empty());
}

#[test]
fn an_existing_git_directory_is_refused_and_untouched() {
    let sb = Sandbox::new();
    let root = plain(&sb, "col");
    fs::create_dir(root.join(".git")).unwrap();
    assert_eq!(
        init_check(&root, &options(&sb)).unwrap(),
        InitCheck::HasGitDir
    );
    assert_eq!(
        refused(init_repo(&root, &options(&sb))),
        InitCheck::HasGitDir
    );
    assert_eq!(listing(&root), [".git"]);
    assert!(listing(&root.join(".git")).is_empty());
}

#[test]
fn a_gitfile_pointing_nowhere_is_refused_and_untouched() {
    let sb = Sandbox::new();
    let root = plain(&sb, "col");
    write(&root, ".git", "gitdir: /nowhere/at/all\n");
    assert_eq!(
        init_check(&root, &options(&sb)).unwrap(),
        InitCheck::HasGitDir
    );
    assert_eq!(
        refused(init_repo(&root, &options(&sb))),
        InitCheck::HasGitDir
    );
    assert_eq!(listing(&root), [".git"]);
}

#[test]
fn without_git_init_is_unavailable_and_writes_nothing() {
    let sb = Sandbox::new();
    let root = plain(&sb, "col");
    let opts = options(&sb).env("PATH", sb.empty_bin());
    assert_eq!(init_check(&root, &opts).unwrap(), InitCheck::Unavailable);
    assert_eq!(refused(init_repo(&root, &opts)), InitCheck::Unavailable);
    assert!(listing(&root).is_empty());
}

#[test]
fn a_bare_repository_is_refused_and_untouched() {
    let sb = Sandbox::new();
    sb.git(sb.path(), &["init", "-q", "--bare", "b.git"]);
    let root = sb.path().join("b.git");
    let before = listing(&root);
    assert_eq!(
        refused(init_repo(&root, &options(&sb))),
        InitCheck::InsideRepo
    );
    assert_eq!(listing(&root), before);
}

#[cfg(unix)]
#[test]
fn an_unreadable_default_branch_setting_writes_nothing() {
    let sb = Sandbox::new();
    let root = plain(&sb, "col");
    // Every config lookup fails as a broken config file would; other calls reach the real git.
    let body = format!(
        "#!/bin/sh\ncase \"$*\" in *\" config \"*) echo 'bad config line 1' >&2; exit 3 ;; esac\nexec '{}' \"$@\"\n",
        real_git().display()
    );
    let bin = sb.fake_git("fake", &body);
    let opts = options(&sb).env("PATH", path_with(&bin));
    assert!(matches!(init_repo(&root, &opts), Err(InitError::Git(_))));
    assert!(listing(&root).is_empty());
}

#[test]
fn a_folder_not_made_yet_is_checked_at_its_nearest_existing_parent() {
    let sb = Sandbox::new();
    let outside = plain(&sb, "plain").join("new/col");
    assert_eq!(
        init_check(&outside, &options(&sb)).unwrap(),
        InitCheck::Ready
    );
    let inside = sb.repo("r").join("new/col");
    assert_eq!(
        init_check(&inside, &options(&sb)).unwrap(),
        InitCheck::InsideRepo
    );
    assert!(!outside.exists() && !inside.exists());
}
