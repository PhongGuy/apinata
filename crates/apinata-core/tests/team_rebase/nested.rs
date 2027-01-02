//! A repository of its own inside the collection: no pull or switch writes into it, no bulk action
//! takes it, and sync goes on beside it.

use super::case_pairs::{ignores_case, pulled, squashed};
use super::half_done::{marked, snapshot, text};
use super::own_files::{Go, ROUTES, add_submodule, by_hand, on_main, to_topic};
use super::*;
#[cfg(unix)]
use crate::git_sync::{logged, wrapped};

use apinata_core::team::{SyncFailure, classify};
use apinata_core::{CommitError, SwitchError, Switched, branches, commit_all, switch_branch};
use apinata_core::{discard_changes, is_dirty, own_repositories_text, squash_unpushed, stage};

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
    with_submodule_at(sb, "sub")
}

/// [`with_submodule`], at `rel`.
pub fn with_submodule_at(sb: &Sandbox, rel: &str) -> PathBuf {
    let col = base_with(sb, &[]);
    let lib = sb.repo("lib");
    write(&lib, "s.yml", "s\n");
    sb.commit_all(&lib, "lib");
    let seed = sb.path().join("seed");
    let allow = "protocol.file.allow=always";
    let url = lib.to_str().unwrap();
    sb.git(&seed, &["switch", "-q", "main"]);
    sb.git(&seed, &["-c", allow, "submodule", "add", "-q", url, rel]);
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
    refused_as(go, sb, col, folder, at_it, false);
}

/// [`refused`], where git may track files in the folder.
fn refused_as(go: Go, sb: &Sandbox, col: &Path, folder: &str, at_it: bool, has_tracked: bool) {
    let before = (rev(sb, col, "HEAD"), snapshot(col));
    let got = go(sb, col);
    assert!(
        matches!(&got, Err(SyncError::RepositoryInTheWay { path, submodule, tracked })
            if path == folder && *submodule == at_it && *tracked == has_tracked),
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

/// [`switch_to`], `ago` seconds before the tests began.
fn switch_ago(sb: &Sandbox, ago: u64, col: &Path, name: &str) -> Result<Switched, SwitchError> {
    let rows = branches(col, &sb.options()).unwrap();
    let row = rows.iter().find(|row| row.local.as_deref() == Some(name));
    switch_branch(col, row.unwrap(), &sb.options_ago(ago))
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

/// Git looks at the whole repository, so what leaves the submodule has to leave that too.
#[test]
fn a_submodule_of_a_collection_in_a_subfolder_leaves_the_whole_repository() {
    for go in EVERY_PULL {
        let sb = Sandbox::new();
        let repo = with_submodule_at(&sb, "team/sub");
        let col = repo.join("team");
        sb.git(&sb.path().join("seed"), &["rm", "-q", "team/sub"]);
        let tip = teammate(&sb, &[("team/sub/new.yml", Some("theirs\n"))]);
        refused(go, &sb, &col, "team/sub", false);
        empty(&sb, &col.join("sub"));
        assert!(!commits(&sb, &col) && clean(&sb, &repo));
        go(&sb, &col).unwrap();
        assert_eq!(rev(&sb, &repo, "HEAD"), tip);
        assert_eq!(text(&col, "sub/new.yml"), "theirs\n");
        assert!(clean(&sb, &repo) && !commits(&sb, &col));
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
                matches!(&got, Err(SwitchError::RepositoryInTheWay { path, submodule, tracked: false })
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
    // With a commit of mine in it, it is still this repository's submodule. The next commit leaves
    // it out, since the branch had no submodule when I moved it.
    switch_ago(&sb, 300, &col, "plain").unwrap();
    write(&col, "sub/s.yml", "mine\n");
    sb.git_ago(200, &col.join("sub"), &["commit", "-q", "-a", "-m", "mine"]);
    let team = rev(&sb, &col, "main:sub");
    switch_ago(&sb, 100, &col, "main").unwrap();
    assert_eq!(text(&col, "sub/s.yml"), "mine\n");
    assert!(!commits(&sb, &col));
    assert_eq!(rev(&sb, &col, "HEAD:sub"), team);
}

/// My repository is further down in a submodule that was never filled, and a teammate puts a file
/// there in its place. Git lists nothing below a submodule, and its status is clean.
fn mine_below_a_submodule(sb: &Sandbox) -> PathBuf {
    let col = base_with(sb, &[]);
    let at = rev(sb, &col, "HEAD");
    on_main(sb, |seed| add_submodule(sb, seed, "sub", &at));
    sb.git(&col, &["pull", "-q", "--ff-only"]);
    repository(sb, &col, "sub/deep/own");
    on_main(sb, |seed| {
        let entry = format!(
            "100644,{},sub/deep/own/new.yml",
            rev(sb, seed, "HEAD:a.txt")
        );
        sb.git(seed, &["update-index", "--force-remove", "sub"]);
        sb.git(seed, &["update-index", "--add", "--cacheinfo", &entry]);
    });
    assert!(clean(sb, &col));
    col
}

#[test]
fn a_repository_below_a_submodule_that_goes_away_stops_the_pull() {
    for go in EVERY_PULL {
        let sb = Sandbox::new();
        let col = mine_below_a_submodule(&sb);
        refused(go, &sb, &col, "sub/deep/own", false);
        empty(&sb, &col.join("sub/deep/own"));
        go(&sb, &col).unwrap();
        assert_eq!(text(&col, "sub/deep/own/new.yml"), "a\n");
        assert!(clean(&sb, &col) && !commits(&sb, &col));
    }
}

#[test]
fn a_repository_below_a_submodule_that_goes_away_stops_the_switch() {
    for route in ROUTES {
        let sb = Sandbox::new();
        let col = mine_below_a_submodule(&sb);
        let go = to_topic(&sb, &col, route);
        refused_switch(&go, &sb, &col, "sub/deep/own", false, false);
        empty(&sb, &col.join("sub/deep/own"));
        go().unwrap();
        assert_eq!(text(&col, "sub/deep/own/new.yml"), "a\n");
        assert!(clean(&sb, &col));
    }
}

/// `go` names the repository `folder` and changes nothing.
fn refused_switch(
    go: &impl Fn() -> Result<Switched, SwitchError>,
    sb: &Sandbox,
    col: &Path,
    folder: &str,
    at_it: bool,
    has_tracked: bool,
) {
    let before = (rev(sb, col, "HEAD"), snapshot(col));
    let got = go();
    assert!(
        matches!(&got, Err(SwitchError::RepositoryInTheWay { path, submodule, tracked })
            if path == folder && *submodule == at_it && *tracked == has_tracked),
        "{got:?}"
    );
    assert_eq!((rev(sb, col, "HEAD"), snapshot(col)), before);
    assert!(!marked(sb, col), "no move was recorded");
}

/// My repository at `ig`, which git ignores, and a teammate's submodule for the same place.
fn ignored_for_a_submodule(sb: &Sandbox, at_mine: bool) -> PathBuf {
    let col = base_with(sb, &[]);
    write(&col, ".git/info/exclude", "ig/\n");
    let mine = repository(sb, &col, "ig");
    let at = rev(sb, if at_mine { &mine } else { &col }, "HEAD");
    on_main(sb, |seed| add_submodule(sb, seed, "ig", &at));
    col
}

/// Makes the folder `api` of `col`, whose files git tracks, a repository of its own too.
pub fn own_git_in_api(sb: &Sandbox, col: &Path) {
    let at = col.join("api");
    sb.git(&at, &["init", "-q", "-b", "main"]);
    sb.commit_all(&at, "mine");
    assert!(clean(sb, col));
}

/// A teammate puts a submodule at the commit `at` in the place of `api/r.yml`; returns the new tip.
pub fn submodule_for_api(sb: &Sandbox, at: &str) -> String {
    on_main(sb, |seed| {
        sb.git(seed, &["update-index", "--force-remove", "api/r.yml"]);
        add_submodule(sb, seed, "api", at);
    })
}

/// A teammate puts a file in the place of `api/r.yml`.
pub fn file_for_api(sb: &Sandbox) {
    on_main(sb, |seed| {
        let entry = format!("100644,{},api", rev(sb, seed, "HEAD:a.txt"));
        sb.git(seed, &["update-index", "--force-remove", "api/r.yml"]);
        sb.git(seed, &["update-index", "--add", "--cacheinfo", &entry]);
    });
}

/// The tracked folder `api` with my own `.git`, and a teammate's submodule for its place, at my
/// commit or another; returns the new tip too.
pub fn tracked_for_a_submodule(sb: &Sandbox, at_mine: bool) -> (PathBuf, String) {
    let col = base_with(sb, &[("api/r.yml", Some("r\n"))]);
    own_git_in_api(sb, &col);
    let whose = if at_mine {
        col.join("api")
    } else {
        col.clone()
    };
    let tip = submodule_for_api(sb, &rev(sb, &whose, "HEAD"));
    (col, tip)
}

#[test]
fn a_submodule_at_an_ignored_repository_stops_the_pull() {
    for go in EVERY_PULL {
        let sb = Sandbox::new();
        let col = ignored_for_a_submodule(&sb, false);
        refused(go, &sb, &col, "ig", true);
        empty(&sb, &col.join("ig"));
        go(&sb, &col).unwrap();
        assert!(clean(&sb, &col) && !commits(&sb, &col));

        let sb = Sandbox::new();
        let col = ignored_for_a_submodule(&sb, true);
        go(&sb, &col).unwrap();
        assert_eq!(text(&col, "ig/n.yml"), "n\n");
        assert!(clean(&sb, &col) && !commits(&sb, &col));
    }
}

/// Does what the error says about a tracked folder: only its `.git` leaves, and that is no change.
fn take_git_out_of_api(sb: &Sandbox, col: &Path) {
    fs::rename(col.join("api/.git"), sb.path().join("api.git")).unwrap();
    assert!(clean(sb, col) && !commits(sb, col));
}

/// The submodule is at `api`, and nothing of mine was committed or is left to commit.
fn has_the_submodule(sb: &Sandbox, col: &Path, tip: &str) {
    assert_eq!(rev(sb, col, "HEAD"), tip);
    let index = sb.git(col, &["ls-files", "-s", "api"]);
    assert!(index.starts_with("160000 "), "{index}");
    assert!(clean(sb, col) && !commits(sb, col));
    assert!(sb.path().join("api.git/HEAD").is_file());
}

/// To empty the folder would delete the tracked files for the team, and at the submodule's commit
/// the move would leave an edit that no commit takes.
#[test]
fn a_submodule_at_a_tracked_folder_asks_only_for_its_git() {
    for go in EVERY_PULL {
        for at_mine in [false, true] {
            let sb = Sandbox::new();
            let (col, tip) = tracked_for_a_submodule(&sb, at_mine);
            refused_as(go, &sb, &col, "api", true, true);
            take_git_out_of_api(&sb, &col);
            go(&sb, &col).unwrap();
            has_the_submodule(&sb, &col, &tip);
        }
    }
}

#[test]
fn a_submodule_at_a_tracked_folder_stops_the_switch_until_its_git_is_out() {
    for route in ROUTES {
        for at_mine in [false, true] {
            let sb = Sandbox::new();
            let (col, tip) = tracked_for_a_submodule(&sb, at_mine);
            let go = to_topic(&sb, &col, route);
            refused_switch(&go, &sb, &col, "api", true, true);
            take_git_out_of_api(&sb, &col);
            go().unwrap();
            has_the_submodule(&sb, &col, &tip);
            assert_eq!(sb.git(&col, &["show", "main:api/r.yml"]), "r\n");
        }
    }
}

#[test]
fn a_submodule_at_an_ignored_repository_stops_the_switch() {
    for route in ROUTES {
        let sb = Sandbox::new();
        let col = ignored_for_a_submodule(&sb, false);
        let go = to_topic(&sb, &col, route);
        refused_switch(&go, &sb, &col, "ig", true, false);
        empty(&sb, &col.join("ig"));
        go().unwrap();
        assert!(clean(&sb, &col));
    }
}

#[test]
fn a_file_for_a_tracked_folder_asks_only_for_its_git() {
    let ready = |sb: &Sandbox| {
        let col = base_with(sb, &[("api/r.yml", Some("r\n"))]);
        own_git_in_api(sb, &col);
        file_for_api(sb);
        col
    };
    for go in EVERY_PULL {
        let sb = Sandbox::new();
        let col = ready(&sb);
        let got = go(&sb, &col);
        assert!(
            matches!(&got, Err(SyncError::InTheWay { paths }) if *paths == ["api/.git"]),
            "{got:?}"
        );
        take_git_out_of_api(&sb, &col);
        go(&sb, &col).unwrap();
        assert_eq!(text(&col, "api"), "a\n");
        assert!(clean(&sb, &col));
    }
    for route in ROUTES {
        let sb = Sandbox::new();
        let col = ready(&sb);
        let go = to_topic(&sb, &col, route);
        let got = go();
        assert!(
            matches!(&got, Err(SwitchError::WouldOverwrite { paths }) if *paths == ["api/.git"]),
            "{got:?}"
        );
        take_git_out_of_api(&sb, &col);
        go().unwrap();
        assert_eq!(text(&col, "api"), "a\n");
    }
}

/// Git replaces the link and leaves what it leads to alone.
#[cfg(unix)]
#[test]
fn a_repository_behind_a_link_above_is_not_in_the_way() {
    let ready = |sb: &Sandbox| {
        let col = base_with(sb, &[]);
        let outside = sb.path().join("outside");
        repository(sb, &outside, "own");
        std::os::unix::fs::symlink("../../outside", col.join("api")).unwrap();
        assert!(col.join("api/own/.git").exists());
        sb.commit_all(&col, "link");
        sb.git(&col, &["push", "-q", "origin", "main"]);
        let at = rev(sb, &col, "HEAD");
        on_main(sb, |seed| {
            sb.git(seed, &["update-index", "--force-remove", "api"]);
            add_submodule(sb, seed, "api/own", &at);
        });
        col
    };
    let unharmed = |sb: &Sandbox, col: &Path| {
        assert_eq!(text(sb.path(), "outside/own/n.yml"), "n\n");
        assert!(col.join("api").symlink_metadata().unwrap().is_dir());
        assert!(clean(sb, col));
    };
    for go in EVERY_PULL {
        let sb = Sandbox::new();
        let col = ready(&sb);
        go(&sb, &col).unwrap();
        unharmed(&sb, &col);
    }
    for route in ROUTES {
        let sb = Sandbox::new();
        let col = ready(&sb);
        to_topic(&sb, &col, route)().unwrap();
        unharmed(&sb, &col);
    }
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
    let (opts, log) = wrapped(&sb, "looking", "none", ":", "");
    apinata_core::pull(&col, &CancelFlag::new(), &opts).unwrap();
    let log = logged(&log);
    assert!(
        log.contains("diff-tree") && !log.contains("ls-files --others"),
        "{log}"
    );
}

#[test]
fn the_text_about_a_submodule_says_to_push_first() {
    let want = |whose| {
        format!(
            "Nothing was changed: {whose} has one or more files in the place of the submodule \
             a/sub, and the folder a/sub on this computer may have commits that your branch's \
             version of it lacks. Commit and push what you changed in it or in a submodule inside \
             it. Copy the files there that git ignores to a folder outside your collection's git \
             repository, since the next step may replace them. Then run git submodule update --init \
             --recursive --checkout with its name in the top folder of your git repository, and try again."
        )
    };
    let path = || "a/sub".to_owned();
    let error = SyncError::SubmoduleInTheWay { path: path() };
    let message = want("your team");
    assert_eq!(error.to_string(), message);
    assert_eq!(
        classify(&error),
        SyncFailure::RepositoryInTheWay { message }
    );
    let error = SwitchError::SubmoduleInTheWay { path: path() };
    assert_eq!(error.to_string(), want("the branch"));
}

#[test]
fn the_text_says_what_the_team_has_and_what_to_do() {
    let start = "but the folder a/sub on this computer is a git repository of its own. Going on \
                 could change what your team has there.";
    // With `.git` gone first, or inside the same repository, sync would take the rest for new files.
    let all = "Move everything in it to a folder outside your collection's git repository, hidden \
               files too and .git last, and leave a/sub itself empty. Then try again.";
    let only_git = "Move a/sub/.git to a folder outside your collection's git repository and leave \
                    the other files in a/sub where they are. Then try again.";
    for (submodule, tracked, has, advice) in [
        (false, false, "files in", all),
        (true, false, "a submodule at", all),
        (true, true, "a submodule at", only_git),
    ] {
        let path = || "a/sub".to_owned();
        let error = SyncError::RepositoryInTheWay {
            path: path(),
            submodule,
            tracked,
        };
        let want = format!("Nothing was changed: your team has {has} a/sub, {start} {advice}");
        assert_eq!(error.to_string(), want);
        let message = want;
        assert_eq!(
            classify(&error),
            SyncFailure::RepositoryInTheWay { message }
        );
        let error = SwitchError::RepositoryInTheWay {
            path: path(),
            submodule,
            tracked,
        };
        let want = format!("Nothing was changed: the branch has {has} a/sub, {start} {advice}");
        assert_eq!(error.to_string(), want);
    }
}

fn in_commit(sb: &Sandbox, repo: &Path) -> Vec<String> {
    let args = ["ls-tree", "-r", "-z", "--full-tree", "--name-only", "HEAD"];
    let listed = sb.git(repo, &args);
    listed.split_terminator('\0').map(str::to_owned).collect()
}

fn has(sb: &Sandbox, repo: &Path, rel: &str) -> bool {
    in_commit(sb, repo).iter().any(|path| path == rel)
}

#[test]
fn a_new_file_of_the_teams_in_my_repository_stops_the_pull() {
    // New, in a new folder, and moved there on the team's side.
    let rows: [&[(&str, Option<&str>)]; 3] = [
        &[("own/new.yml", Some("a\n"))],
        &[("own/deep/new.yml", Some("a\n"))],
        &[("a.txt", None), ("own/a.txt", Some("a\n"))],
    ];
    for theirs in rows {
        for go in EVERY_PULL {
            let sb = Sandbox::new();
            let col = base_with(&sb, &[]);
            repository(&sb, &col, "own");
            let tip = teammate(&sb, theirs);
            refused(go, &sb, &col, "own", false);
            assert!(!commits(&sb, &col));
            empty(&sb, &col.join("own"));
            go(&sb, &col).unwrap();
            assert_eq!(rev(&sb, &col, "HEAD"), tip);
            assert!(clean(&sb, &col) && !commits(&sb, &col));
        }
    }
}

#[test]
fn a_submodule_of_the_teams_at_my_repository_stops_the_pull() {
    for go in EVERY_PULL {
        let sb = Sandbox::new();
        let col = base_with(&sb, &[]);
        let own = repository(&sb, &col, "own");
        let other = rev(&sb, &col, "HEAD");
        on_main(&sb, |seed| add_submodule(&sb, seed, "own", &other));
        refused(go, &sb, &col, "own", true);
        assert!(!commits(&sb, &col));
        // Mine is what the team points to now, so nothing would be overwritten.
        let mine = rev(&sb, &own, "HEAD");
        on_main(&sb, |seed| add_submodule(&sb, seed, "own", &mine));
        go(&sb, &col).unwrap();
        assert!(clean(&sb, &col) && !commits(&sb, &col));
        assert_eq!(text(&col, "own/n.yml"), "n\n");
    }
}

#[test]
fn a_linked_worktree_is_a_repository_too() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[]);
    sb.git(&col, &["worktree", "add", "-q", "-b", "wt", "wt"]);
    assert!(col.join("wt/.git").is_file());
    teammate(&sb, &[("wt/new.yml", Some("theirs\n"))]);
    refused(pulled, &sb, &col, "wt", false);
    assert!(!commits(&sb, &col));
}

#[test]
fn my_repository_is_found_under_a_name_in_other_case() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[]);
    if !ignores_case(&col) {
        return;
    }
    repository(&sb, &col, "Own");
    teammate(&sb, &[("own/new.yml", Some("theirs\n"))]);
    refused(pulled, &sb, &col, "Own", false);
}

#[test]
fn a_repository_in_a_folder_that_the_team_moves_stays() {
    for go in EVERY_PULL {
        let sb = Sandbox::new();
        let col = base_with(&sb, &[("d/x.yml", Some("x\n"))]);
        repository(&sb, &col, "d/own");
        teammate(&sb, &[("d/x.yml", None), ("e/x.yml", Some("x\n"))]);
        go(&sb, &col).unwrap();
        assert_eq!(text(&col, "e/x.yml"), "x\n");
        assert_eq!(text(&col, "d/own/n.yml"), "n\n");
        assert!(!col.join("d/x.yml").exists() && !commits(&sb, &col));
    }
}

#[test]
fn a_named_command_says_to_move_my_repository_first() {
    let sb = Sandbox::new();
    let col = crate::rewritten_history::disagree(&sb);
    teammate(&sb, &[("own/new.yml", Some("theirs\n"))]);
    repository(&sb, &col, "own");
    let got = crate::rewritten_history::hand(&sb, &col);
    assert!(
        matches!(&got, Err(SyncError::Rewritten { paths, .. }) if **paths == ["own"]),
        "{got:?}"
    );
}

#[test]
fn a_removed_submodule_is_not_committed_again() {
    for by_hand in [false, true] {
        let sb = Sandbox::new();
        let col = with_submodule(&sb);
        let tip = remove_submodule(&sb, &[]);
        if by_hand {
            let done = apinata_core::pull(&col, &CancelFlag::new(), &sb.options()).unwrap();
            assert_eq!(done.left, None);
        } else {
            pull(&sb, &col, &sb.path().join("copies")).unwrap();
        }
        assert_eq!(rev(&sb, &col, "HEAD"), tip);
        assert_eq!(text(&col, "sub/s.yml"), "s\n");
        assert!(!commits(&sb, &col), "by hand: {by_hand}");
        write(&col, "new.yml", "n\n");
        assert!(commits(&sb, &col));
        assert!(has(&sb, &col, "new.yml") && !has(&sb, &col, "sub"));
        assert_eq!(text(&col, "sub/s.yml"), "s\n");
    }
}

#[test]
fn a_pull_goes_on_beside_a_repository_of_its_own() {
    for squash in [false, true] {
        let sb = Sandbox::new();
        let col = base_with(&sb, &[]);
        edit(&sb, &col, &[("mine.txt", Some("m\n"))]);
        repository(&sb, &col, "own");
        repository(&sb, &col, "deep/er/own");
        teammate(&sb, &[("x.txt", Some("x\n"))]);
        let copies = sb.path().join("copies");
        let got = match squash {
            true => squash_unpushed(&col, "m", &copies, &CancelFlag::new(), &sb.options()),
            false => pull(&sb, &col, &copies),
        };
        assert!(matches!(got, Ok(RebasePulled::Rebased { .. })), "{got:?}");
        assert_eq!(text(&col, "x.txt"), "x\n");
        assert_eq!(text(&col, "mine.txt"), "m\n");
        assert!(!is_dirty(&col, &sb.options()).unwrap());
        assert!(!commits(&sb, &col));
        assert_eq!(text(&col, "deep/er/own/n.yml"), "n\n");
    }
}

#[test]
fn a_new_file_beside_the_repository_still_counts() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[]);
    repository(&sb, &col, "deep/own");
    assert!(!is_dirty(&col, &sb.options()).unwrap());
    write(&col, "deep/new.yml", "n\n");
    assert!(is_dirty(&col, &sb.options()).unwrap());
    let got = pull(&sb, &col, &sb.path().join("copies"));
    assert!(matches!(got, Err(SyncError::Dirty)), "{got:?}");
    assert!(commits(&sb, &col));
    assert!(has(&sb, &col, "deep/new.yml") && !has(&sb, &col, "deep/own"));
}

// `git add -A` fails on one, which stopped sync.
#[test]
fn a_repository_without_a_commit_does_not_stop_sync() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[]);
    sb.git(&col, &["init", "-q", "empty"]);
    write(&col, "new.yml", "n\n");
    assert!(commits(&sb, &col));
    assert!(has(&sb, &col, "new.yml") && !has(&sb, &col, "empty"));
    teammate(&sb, &[("x.txt", Some("x\n"))]);
    pull(&sb, &col, &sb.path().join("copies")).unwrap();
    assert_eq!(text(&col, "x.txt"), "x\n");
}

#[test]
fn a_nested_repository_is_left_out_from_a_subfolder_collection() {
    let sb = Sandbox::new();
    let top = base_with(&sb, &[("api/r.yml", Some("r\n"))]);
    let root = top.join("api");
    repository(&sb, &top, "beside");
    repository(&sb, &top, "api/own");
    write(&top, "api/new.yml", "n\n");
    // A new file outside the collection is still seen and named, and it alone.
    write(&top, "top.yml", "t\n");
    let got = commit_all(&root, "m", &sb.options());
    assert!(
        matches!(&got, Err(CommitError::StagedOutside { paths, .. }) if *paths == [Path::new("top.yml")]),
        "{got:?}"
    );
    sb.git(&top, &["rm", "-q", "-f", "top.yml"]);
    assert!(commits(&sb, &root));
    let want = ["a.txt", "api/new.yml", "api/r.yml", "opencollection.yml"];
    assert_eq!(in_commit(&sb, &top), want);
    assert!(!is_dirty(&root, &sb.options()).unwrap());
    let got = pull(&sb, &root, &sb.path().join("copies"));
    assert_eq!(got.unwrap(), RebasePulled::UpToDate);
}

#[test]
fn a_collection_that_is_or_is_in_such_a_repository_commits_as_before() {
    let sb = Sandbox::new();
    let outer = base_with(&sb, &[]);
    let own = repository(&sb, &outer, "own");
    let before = rev(&sb, &outer, "HEAD");
    write(&own, "api/one.yml", "1\n");
    assert!(commits(&sb, &own.join("api")));
    write(&own, "two.yml", "2\n");
    assert!(commits(&sb, &own));
    assert_eq!(in_commit(&sb, &own), ["api/one.yml", "n.yml", "two.yml"]);
    assert_eq!(rev(&sb, &outer, "HEAD"), before);
}

#[test]
fn odd_names_are_left_out_and_nothing_else() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[]);
    let mut names = vec!["sp ace", "[b]", "-d", "!x"];
    // Windows can't have these.
    if cfg!(unix) {
        names.extend(["new\nline", ":(top)x", "st*r", "b\\s"]);
    }
    for name in names {
        repository(&sb, &col, name);
    }
    write(&col, "b", "b\n");
    write(&col, "star", "s\n");
    assert!(commits(&sb, &col));
    assert_eq!(
        in_commit(&sb, &col),
        ["a.txt", "b", "opencollection.yml", "star"]
    );
    assert!(!is_dirty(&col, &sb.options()).unwrap());
}

// Only Linux takes any bytes for a name.
#[cfg(target_os = "linux")]
#[test]
fn a_name_that_is_not_utf8_is_left_out() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt as _;
    let sb = Sandbox::new();
    let col = base_with(&sb, &[]);
    let own = repository(&sb, &col, "plain");
    let odd = col.join(OsStr::from_bytes(b"o\xffn"));
    fs::rename(own, &odd).unwrap();
    write(&col, "new.yml", "n\n");
    assert!(commits(&sb, &col));
    assert_eq!(
        in_commit(&sb, &col),
        ["a.txt", "new.yml", "opencollection.yml"]
    );
    assert!(!is_dirty(&col, &sb.options()).unwrap());
    assert!(odd.join("n.yml").is_file());
}

#[test]
fn a_submodule_added_on_purpose_is_committed_and_followed() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[]);
    let own = repository(&sb, &col, "own");
    repository(&sb, &col, "other");
    sb.git(&col, &["add", "own"]);
    assert!(commits(&sb, &col));
    assert!(has(&sb, &col, "own") && !has(&sb, &col, "other"));
    write(&own, "n.yml", "2\n");
    sb.git_ago(100, &own, &["commit", "-q", "-a", "-m", "two"]);
    assert!(commits(&sb, &col));
    let at = sb.git(&col, &["ls-tree", "HEAD", "own"]);
    assert!(at.contains(&rev(&sb, &own, "HEAD")), "{at}");
}

#[test]
fn a_submodule_taken_out_by_hand_stays_out() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[]);
    repository(&sb, &col, "own");
    sb.git(&col, &["add", "own"]);
    assert!(commits(&sb, &col));
    sb.git(&col, &["rm", "-q", "--cached", "own"]);
    assert!(commits(&sb, &col));
    assert!(!has(&sb, &col, "own"));
    assert!(!commits(&sb, &col));
    assert_eq!(text(&col, "own/n.yml"), "n\n");
}

#[test]
fn a_tracked_folder_that_became_a_repository_is_committed_as_before() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[("api/r.yml", Some("r\n"))]);
    sb.git(&col, &["init", "-q", "api"]);
    write(&col, "api/r.yml", "changed\n");
    write(&col, "api/new.yml", "n\n");
    assert!(commits(&sb, &col));
    assert_eq!(sb.git(&col, &["show", "HEAD:api/r.yml"]), "changed\n");
    assert!(has(&sb, &col, "api/new.yml"));
}

#[test]
fn a_file_of_the_teams_in_its_place_stops_the_pull_by_name() {
    // A file for the folder replaces it, which has its own error; one in it does not.
    for (theirs, in_it) in [("own", false), ("own/n.yml", true)] {
        let sb = Sandbox::new();
        let col = base_with(&sb, &[]);
        repository(&sb, &col, "own");
        let before = rev(&sb, &col, "HEAD");
        teammate(&sb, &[(theirs, Some("theirs\n"))]);
        if in_it {
            refused(pulled, &sb, &col, "own", false);
        } else {
            let got = pulled(&sb, &col);
            assert!(
                matches!(&got, Err(SyncError::InTheWay { paths }) if *paths == ["own"]),
                "{got:?}"
            );
        }
        assert_eq!(rev(&sb, &col, "HEAD"), before);
        assert_eq!(text(&col, "own/n.yml"), "n\n");
    }
}

/// Git would take the whole folder away for the file, with my repository in it.
#[test]
fn a_file_of_the_teams_for_a_folder_above_my_repository_stops_the_pull() {
    for go in EVERY_PULL {
        for tracked in [false, true] {
            let sb = Sandbox::new();
            let col = match tracked {
                true => base_with(&sb, &[("deep/x.yml", Some("x\n"))]),
                false => base_with(&sb, &[]),
            };
            repository(&sb, &col, "deep/own");
            on_main(&sb, |seed| {
                let entry = format!("100644,{},deep", rev(&sb, seed, "HEAD:a.txt"));
                if tracked {
                    sb.git(seed, &["update-index", "--force-remove", "deep/x.yml"]);
                }
                sb.git(seed, &["update-index", "--add", "--cacheinfo", &entry]);
            });
            let before = (rev(&sb, &col, "HEAD"), snapshot(&col));
            let got = go(&sb, &col);
            assert!(
                matches!(&got, Err(SyncError::InTheWay { paths }) if *paths == ["deep/own"]),
                "{got:?}"
            );
            assert_eq!((rev(&sb, &col, "HEAD"), snapshot(&col)), before);
        }
    }
}

#[test]
fn a_discard_leaves_it_and_the_tree_counts_as_clean() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[]);
    repository(&sb, &col, "own");
    repository(&sb, &col, "deep/own");
    write(&col, "deep/new.yml", "n\n");
    write(&col, "a.txt", "mine\n");
    discard_changes(&col, &sb.options()).unwrap();
    assert!(!is_dirty(&col, &sb.options()).unwrap());
    assert!(!col.join("deep/new.yml").exists());
    assert_eq!(text(&col, "a.txt"), "a\n");
    assert_eq!(text(&col, "own/n.yml"), "n\n");
    assert_eq!(text(&col, "deep/own/n.yml"), "n\n");
}

#[cfg(unix)]
#[test]
fn without_one_git_is_asked_nothing_more() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[]);
    write(&col, "new.yml", "n\n");
    let (opts, log) = wrapped(&sb, "looking", "none", ":", "");
    assert!(is_dirty(&col, &opts).unwrap());
    assert_eq!(logged(&log).lines().count(), 1);
    let (opts, log) = wrapped(&sb, "committing", "none", ":", "");
    assert!(commit_all(&col, "m", &opts).unwrap().is_some());
    let log = logged(&log);
    let lists = log.lines().filter(|l| l.contains("ls-files --others"));
    assert_eq!(lists.count(), 1, "{log}");
    assert!(log.lines().any(|l| l.ends_with(" add -A")), "{log}");
}

/// Git lists nothing below a submodule, so mine shows again only once the team's files replace that.
#[test]
fn my_repository_outlives_a_submodule_that_comes_and_goes_above_it() {
    for go in EVERY_PULL {
        for (theirs, in_mine) in [("d/new.yml", false), ("d/own/new.yml", true)] {
            let sb = Sandbox::new();
            let col = base_with(&sb, &[]);
            repository(&sb, &col, "d/own");
            let at = rev(&sb, &col, "HEAD");
            on_main(&sb, |seed| add_submodule(&sb, seed, "d", &at));
            go(&sb, &col).unwrap();
            assert_eq!(text(&col, "d/own/n.yml"), "n\n");
            assert!(!commits(&sb, &col), "the submodule is the team's");
            let tip = on_main(&sb, |seed| {
                let entry = format!("100644,{},{theirs}", rev(&sb, seed, "HEAD:a.txt"));
                sb.git(seed, &["update-index", "--force-remove", "d"]);
                sb.git(seed, &["update-index", "--add", "--cacheinfo", &entry]);
            });
            if in_mine {
                refused(go, &sb, &col, "d/own", false);
                assert!(!commits(&sb, &col));
                empty(&sb, &col.join("d/own"));
            }
            go(&sb, &col).unwrap();
            assert_eq!(rev(&sb, &col, "HEAD"), tip);
            assert_eq!(text(&col, theirs), "a\n");
            assert!(!commits(&sb, &col) && !is_dirty(&col, &sb.options()).unwrap());
            if !in_mine {
                assert_eq!(text(&col, "d/own/n.yml"), "n\n");
                assert!(!col.join("d/own/new.yml").exists());
            }
        }
    }
}

/// What the next commit would add, change or delete, conflicts left out.
fn staged(sb: &Sandbox, col: &Path) -> Vec<String> {
    let args = [
        "diff",
        "--cached",
        "--name-only",
        "--no-renames",
        "--diff-filter=AMD",
    ];
    sb.git(col, &args).lines().map(str::to_owned).collect()
}

fn paths(names: &[&str]) -> Vec<PathBuf> {
    names.iter().map(PathBuf::from).collect()
}

#[test]
fn stage_all_leaves_a_repository_out_and_its_name_takes_it() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[]);
    repository(&sb, &col, "own");
    repository(&sb, &col, "deep/own");
    write(&col, "deep/new.yml", "n\n");
    fs::remove_file(col.join("a.txt")).unwrap();
    let opts = sb.options();
    let done = stage(&col, &["."], &opts).unwrap();
    assert_eq!(done.repositories, paths(&["deep/own", "own"]));
    assert_eq!(done.conflicts, paths(&[]));
    assert_eq!(staged(&sb, &col), ["a.txt", "deep/new.yml"]);
    let done = stage(&col, &["deep"], &opts).unwrap();
    assert_eq!(done.repositories, paths(&["deep/own"]));
    let done = stage(&col, &["./own"], &opts).unwrap();
    assert_eq!(done.repositories, paths(&[]));
    assert_eq!(staged(&sb, &col), ["a.txt", "deep/new.yml", "own"]);
    let done = stage(&col, &[".", "deep/own"], &opts).unwrap();
    assert_eq!(done.repositories, paths(&[]));
    assert_eq!(
        staged(&sb, &col),
        ["a.txt", "deep/new.yml", "deep/own", "own"]
    );
}

/// Given a path in a repository, git looks into it and no longer lists it as one.
#[test]
fn a_path_in_a_repository_does_not_take_it_along_with_a_folder_above() {
    for beside in [true, false] {
        for with_commit in [true, false] {
            let sb = Sandbox::new();
            let col = base_with(&sb, &[]);
            let own = repository(&sb, &col, "deep/own");
            if !with_commit {
                fs::remove_dir_all(own.join(".git")).unwrap();
                sb.git(&own, &["init", "-q"]);
            }
            write(&col, "deep/new.yml", "n\n");
            let mut want = vec!["deep/own"];
            if beside {
                repository(&sb, &col, "deep/other");
                want.insert(0, "deep/other");
            }
            let opts = sb.options();
            for folder in [".", "deep"] {
                for given in [[folder, "deep/own/n.yml"], ["deep/own/n.yml", folder]] {
                    let done = stage(&col, &given, &opts).unwrap();
                    assert_eq!(done.repositories, paths(&want), "{given:?}");
                    assert_eq!(staged(&sb, &col), ["deep/new.yml"], "{given:?}");
                    sb.git(&col, &["reset", "-q"]);
                }
            }
        }
    }
}

#[test]
fn its_name_takes_a_repository_beside_a_folder_above_and_a_path_in_it() {
    for other in [&["other"][..], &[]] {
        let sb = Sandbox::new();
        let col = base_with(&sb, &[]);
        for folder in other {
            repository(&sb, &col, folder);
        }
        repository(&sb, &col, "own");
        for given in [
            &[".", "own"][..],
            &["own", "."],
            &[".", "own/n.yml", "own"],
            &["own", "own/n.yml", "."],
        ] {
            let done = stage(&col, given, &sb.options()).unwrap();
            assert_eq!(done.repositories, paths(other), "{given:?}");
            assert_eq!(staged(&sb, &col), ["own"], "{given:?}");
            let entry = sb.git(&col, &["ls-files", "-s", "own"]);
            assert!(entry.starts_with("160000 "), "{given:?}: {entry}");
            sb.git(&col, &["reset", "-q"]);
        }
    }
}

#[test]
fn a_wrong_path_in_a_repository_is_refused_before_anything_is_staged() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[]);
    repository(&sb, &col, "own");
    write(&col, "new.yml", "n\n");
    let got = stage(&col, &[".", "own/typo.yml"], &sb.options());
    assert!(got.is_err(), "{got:?}");
    assert_eq!(staged(&sb, &col), [""; 0]);
}

#[test]
fn a_conflict_and_a_repository_are_named_apart() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[("b.txt", Some("base\n"))]);
    sb.git(&col, &["switch", "-q", "-c", "side"]);
    edit(&sb, &col, &[("b.txt", Some("side\n"))]);
    sb.git(&col, &["switch", "-q", "main"]);
    edit(&sb, &col, &[("b.txt", Some("main\n"))]);
    sb.git_fails(&col, &["merge", "side"]);
    repository(&sb, &col, "own");
    write(&col, "new.yml", "n\n");
    let done = stage(&col, &["."], &sb.options()).unwrap();
    assert_eq!(done.conflicts, paths(&["b.txt"]));
    assert_eq!(done.repositories, paths(&["own"]));
    assert_eq!(staged(&sb, &col), ["new.yml"]);
}

#[test]
fn the_text_names_the_folders_and_the_way_to_add_one() {
    let names = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
    assert_eq!(own_repositories_text(&[], true), None);
    assert_eq!(
        own_repositories_text(&names(&["sub"]), true).unwrap(),
        "sub is a git repository of its own, so it is not committed or sent to your team. Your \
         copy stays here. To add it on purpose, use git submodule add."
    );
    assert_eq!(
        own_repositories_text(&names(&["sub"]), false).unwrap(),
        "sub is a git repository of its own, so it is not committed. Your copy stays here. To add \
         it on purpose, use git submodule add."
    );
    assert_eq!(
        own_repositories_text(&names(&["a", "b"]), true).unwrap(),
        "a, b are git repositories of their own, so they are not committed or sent to your team. \
         Your copies stay here. To add one on purpose, use git submodule add."
    );
}
