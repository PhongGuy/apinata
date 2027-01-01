//! A repository of its own inside the collection: no pull or switch writes into it, no bulk action
//! takes it, and sync goes on beside it.

use super::case_pairs::{pulled, squashed};
use super::half_done::{marked, snapshot, text};
use super::own_files::{Go, ROUTES, add_submodule, by_hand, on_main, to_topic};
use super::*;

use apinata_core::team::{SyncFailure, classify};
use apinata_core::{SwitchError, Switched, branches, commit_all, switch_branch};

const EVERY_PULL: [Go; 3] = [pulled, by_hand, squashed];

/// Makes the folder `rel` in `root` a repository of its own that holds `n.yml`.
pub fn repository(sb: &Sandbox, root: &Path, rel: &str) -> PathBuf {
    let at = root.join(rel);
    fs::create_dir_all(&at).unwrap();
    sb.git(&at, &["init", "-q", "-b", "main"]);
    write(&at, "n.yml", "n\n");
    sb.commit_all(&at, "own");
    at
}

/// A clone with the submodule `sub` on disk, which holds `s.yml`. Its `.git` is a file.
pub fn with_submodule(sb: &Sandbox) -> PathBuf {
    let col = base_with(sb, &[]);
    let lib = sb.repo("lib");
    write(&lib, "s.yml", "s\n");
    sb.commit_all(&lib, "lib");
    let seed = sb.path().join("seed");
    let allow = "protocol.file.allow=always";
    let url = lib.to_str().unwrap();
    sb.git(&seed, &["switch", "-q", "main"]);
    sb.git(&seed, &["-c", allow, "submodule", "add", "-q", url, "sub"]);
    sb.commit_all(&seed, "add sub");
    sb.git(&seed, &["push", "-q", "origin", "main"]);
    sb.git(&col, &["pull", "-q", "--ff-only"]);
    sb.git(&col, &["-c", allow, "submodule", "update", "-q", "--init"]);
    col
}

/// A teammate removes `sub` and commits `files` with that; returns the new tip.
pub fn remove_submodule(sb: &Sandbox, files: &[(&str, Option<&str>)]) -> String {
    let seed = sb.path().join("seed");
    sb.git(&seed, &["rm", "-q", "sub"]);
    let tip = edit(sb, &seed, files);
    sb.git(&seed, &["push", "-q", "origin", "main"]);
    tip
}

/// Does what the error says: moves everything out of `folder`, hidden files too.
pub fn empty(sb: &Sandbox, folder: &Path) {
    let away = sb.path().join("away");
    fs::create_dir(&away).unwrap();
    for entry in fs::read_dir(folder).unwrap() {
        let entry = entry.unwrap();
        fs::rename(entry.path(), away.join(entry.file_name())).unwrap();
    }
}

/// Whether `commit_all` made a commit.
fn commits(sb: &Sandbox, root: &Path) -> bool {
    commit_all(root, "m", &sb.options()).unwrap().is_some()
}

/// `go` names the repository `folder` and changes nothing.
fn refused(go: Go, sb: &Sandbox, col: &Path, folder: &str, at_it: bool) {
    let before = (rev(sb, col, "HEAD"), snapshot(col));
    let got = go(sb, col);
    assert!(
        matches!(&got, Err(SyncError::RepositoryInTheWay { path, submodule })
            if path == folder && *submodule == at_it),
        "{got:?}"
    );
    assert_eq!((rev(sb, col, "HEAD"), snapshot(col)), before);
    assert!(!marked(sb, col), "no move was recorded");
}

fn switch_to(sb: &Sandbox, col: &Path, name: &str) -> Result<Switched, SwitchError> {
    let rows = branches(col, &sb.options()).unwrap();
    let row = rows.iter().find(|row| row.local.as_deref() == Some(name));
    switch_branch(col, row.unwrap(), &sb.options())
}

#[test]
fn a_submodule_replaced_by_a_folder_stops_the_pull_until_it_is_emptied() {
    for go in EVERY_PULL {
        let sb = Sandbox::new();
        let col = with_submodule(&sb);
        let tip = remove_submodule(&sb, &[("sub/new.yml", Some("theirs\n"))]);
        refused(go, &sb, &col, "sub", false);
        assert!(clean(&sb, &col) && !commits(&sb, &col));
        empty(&sb, &col.join("sub"));
        assert!(clean(&sb, &col));
        go(&sb, &col).unwrap();
        assert_eq!(rev(&sb, &col, "HEAD"), tip);
        assert_eq!(text(&col, "sub/new.yml"), "theirs\n");
        assert!(clean(&sb, &col));
        assert_eq!(text(&sb.path().join("away"), "s.yml"), "s\n");
    }
}

/// What the branch brings to the folder where my repository is.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Brings {
    Files,
    Submodule,
    FilesForASubmodule,
}

#[test]
fn a_switch_into_my_repository_is_refused_by_name() {
    for brings in [Brings::Files, Brings::Submodule, Brings::FilesForASubmodule] {
        for route in ROUTES {
            let sb = Sandbox::new();
            let (col, folder) = match brings {
                Brings::FilesForASubmodule => (with_submodule(&sb), "sub"),
                _ => (base_with(&sb, &[]), "own"),
            };
            match brings {
                Brings::Files => {
                    repository(&sb, &col, "own");
                    teammate(&sb, &[("own/deep/new.yml", Some("theirs\n"))]);
                }
                Brings::Submodule => {
                    repository(&sb, &col, "own");
                    let other = rev(&sb, &col, "HEAD");
                    on_main(&sb, |seed| add_submodule(&sb, seed, "own", &other));
                }
                Brings::FilesForASubmodule => {
                    remove_submodule(&sb, &[("sub/deep/new.yml", Some("theirs\n"))]);
                }
            }
            let at_it = brings == Brings::Submodule;
            let go = to_topic(&sb, &col, route);
            let before = (rev(&sb, &col, "HEAD"), snapshot(&col));
            let got = go();
            assert!(
                matches!(&got, Err(SwitchError::RepositoryInTheWay { path, submodule })
                    if path == folder && *submodule == at_it),
                "{brings:?}, {route:?}: {got:?}"
            );
            assert_eq!((rev(&sb, &col, "HEAD"), snapshot(&col)), before);
            assert!(!marked(&sb, &col));
            empty(&sb, &col.join(folder));
            go().unwrap();
            assert!(clean(&sb, &col), "{brings:?}, {route:?}");
            assert_eq!(col.join(folder).join("deep/new.yml").is_file(), !at_it);
        }
    }
}

#[test]
fn a_switch_away_from_a_submodule_and_back_works() {
    let sb = Sandbox::new();
    let col = with_submodule(&sb);
    sb.git(&col, &["branch", "-q", "plain", "HEAD^"]);
    switch_to(&sb, &col, "plain").unwrap();
    assert_eq!(text(&col, "sub/s.yml"), "s\n");
    switch_to(&sb, &col, "main").unwrap();
    assert_eq!(text(&col, "sub/s.yml"), "s\n");
    assert!(clean(&sb, &col));
    // At another commit it is no longer the branch's copy, and the next commit would say so.
    switch_to(&sb, &col, "plain").unwrap();
    write(&col, "sub/s.yml", "mine\n");
    sb.commit_all(&col.join("sub"), "mine");
    let got = switch_to(&sb, &col, "main");
    assert!(
        matches!(&got, Err(SwitchError::RepositoryInTheWay { path, submodule: true })
            if path == "sub"),
        "{got:?}"
    );
}

/// To empty it would take the files out of the repository it leads to, and the link would stay.
#[cfg(unix)]
#[test]
fn a_link_to_a_repository_in_the_place_of_a_submodule_is_a_file() {
    for route in ROUTES {
        let sb = Sandbox::new();
        let col = with_submodule(&sb);
        remove_submodule(&sb, &[("sub/new.yml", Some("theirs\n"))]);
        sb.git(&col, &["config", "diff.ignoreSubmodules", "all"]);
        let go = to_topic(&sb, &col, route);
        fs::remove_dir_all(col.join("sub")).unwrap();
        let outside = repository(&sb, sb.path(), "outside");
        std::os::unix::fs::symlink(&outside, col.join("sub")).unwrap();
        let got = go();
        assert!(
            matches!(&got, Err(SwitchError::WouldOverwrite { paths }) if *paths == ["sub"]),
            "{route:?}: {got:?}"
        );
        assert_eq!(text(&outside, "n.yml"), "n\n");
    }
}

#[test]
fn a_tracked_folder_with_its_own_git_still_pulls() {
    for go in EVERY_PULL {
        let sb = Sandbox::new();
        let col = base_with(&sb, &[("api/r.yml", Some("r\n"))]);
        sb.git(&col, &["init", "-q", "api"]);
        teammate(&sb, &[("api/new.yml", Some("theirs\n"))]);
        go(&sb, &col).unwrap();
        assert_eq!(text(&col, "api/new.yml"), "theirs\n");
        assert!(clean(&sb, &col));
    }
}

#[test]
fn an_ignored_repository_does_not_stop_a_pull() {
    for go in EVERY_PULL {
        let sb = Sandbox::new();
        let col = base_with(&sb, &[]);
        write(&col, ".git/info/exclude", "ig/\n");
        repository(&sb, &col, "ig");
        teammate(&sb, &[("ig/new.yml", Some("theirs\n"))]);
        go(&sb, &col).unwrap();
        assert_eq!(text(&col, "ig/new.yml"), "theirs\n");
        assert_eq!(text(&col, "ig/n.yml"), "n\n");
        assert!(clean(&sb, &col) && !commits(&sb, &col));
    }
}

#[cfg(unix)]
#[test]
fn a_pull_without_one_makes_no_list_for_it() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[("api/r.yml", Some("r\n"))]);
    teammate(&sb, &[("api/new.yml", Some("theirs\n"))]);
    let (opts, log) = crate::git_sync::wrapped(&sb, "looking", "none", ":", "");
    apinata_core::pull(&col, &CancelFlag::new(), &opts).unwrap();
    let log = crate::git_sync::logged(&log);
    assert!(
        log.contains("diff-tree") && !log.contains("ls-files --others"),
        "{log}"
    );
}

#[test]
fn the_text_says_what_the_team_has_and_what_to_do() {
    let rest = "but the folder a/sub on this computer is a git repository of its own. Going on \
                could change what your team has there. Move everything in it to another folder, \
                hidden files too, and leave a/sub itself empty. Then try again.";
    for (submodule, has) in [(false, "files in"), (true, "a submodule at")] {
        let path = "a/sub".to_owned();
        let error = SyncError::RepositoryInTheWay { path, submodule };
        let want = format!("Nothing was changed: your team has {has} a/sub, {rest}");
        assert_eq!(error.to_string(), want);
        let message = want;
        assert_eq!(
            classify(&error),
            SyncFailure::RepositoryInTheWay { message }
        );
        let path = "a/sub".to_owned();
        let error = SwitchError::RepositoryInTheWay { path, submodule };
        let want = format!("Nothing was changed: the branch has {has} a/sub, {rest}");
        assert_eq!(error.to_string(), want);
    }
}
