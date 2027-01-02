//! A folder that is a git repository of its own was moved by hand: its new place is left out of the
//! commit of everything, so to commit that the old one is gone would delete it for the team.

use super::half_done::{snapshot, text};
use super::nested::{repository, with_submodule, with_submodule_at};
use super::own_files::{add_submodule, on_main};
use super::*;

use std::collections::BTreeMap;

use apinata_core::{CommitError, GitError, commit_all, shell_word, stage};

/// What the commit of everything says as it stops. It staged, committed and moved nothing.
fn told(sb: &Sandbox, col: &Path) -> String {
    let before = state(sb, col);
    let got = commit_all(col, "m", &sb.options());
    assert_eq!(state(sb, col), before);
    match got {
        Err(CommitError::Held(text)) => text,
        other => panic!("expected Held, got {other:?}"),
    }
}

fn state(sb: &Sandbox, col: &Path) -> (String, String, BTreeMap<PathBuf, String>) {
    let index = sb.git(col, &["ls-files", "-s"]);
    (rev(sb, col, "HEAD"), index, snapshot(col))
}

fn commits(sb: &Sandbox, col: &Path) -> bool {
    commit_all(col, "m", &sb.options()).unwrap().is_some()
}

fn has(sb: &Sandbox, col: &Path, rel: &str) -> bool {
    let listed = sb.git(
        col,
        &["ls-tree", "-r", "-z", "--full-tree", "--name-only", "HEAD"],
    );
    listed.split_terminator('\0').any(|path| path == rel)
}

fn mv(col: &Path, from: &str, to: &str) {
    fs::rename(col.join(from), col.join(to)).unwrap();
}

fn one_file(path: &str, folder: &str) -> String {
    format!(
        "{path} is missing from its place, and the same file is in {folder}, which is a git \
         repository of its own and is not sent. Going on would delete {path} for your team, so \
         nothing is sent. If you renamed the folder, rename it back, or move {folder}/.git to a \
         folder outside your collection's git repository. Either way, everything in the folder is \
         part of the next commit, so first move out what should stay yours. If your team should \
         lose the file, stage its deletion in Changes. Sync goes on by itself."
    )
}

fn submodule(path: &str, folder: &str) -> String {
    let word = shell_word(path);
    format!(
        "The submodule {path} is missing from its place, and its repository is in {folder}. Going on \
         would remove it for your team, so nothing is sent. Move it back to {path}, then use git mv \
         to move it. If your team should lose it, run git rm --cached {word} in the top folder of \
         your collection's git repository. If git asks you to stage .gitmodules, do that first. Sync \
         goes on by itself."
    )
}

/// The tracked folder `folder` is a repository of its own too, with a commit or without one.
fn own_git(sb: &Sandbox, col: &Path, folder: &str, with_commit: bool) {
    let at = col.join(folder);
    sb.git(&at, &["init", "-q", "-b", "main"]);
    if with_commit {
        sb.commit_all(&at, "mine");
    }
}

/// `api/r.yml`, in a folder with its own `.git`, was renamed to `renamed`.
pub fn renamed(sb: &Sandbox, with_commit: bool) -> PathBuf {
    let col = base_with(sb, &[("api/r.yml", Some("r\n"))]);
    own_git(sb, &col, "api", with_commit);
    mv(&col, "api", "renamed");
    col
}

#[test]
fn a_renamed_folder_with_its_own_git_is_not_sent_as_deleted() {
    for with_commit in [false, true] {
        let sb = Sandbox::new();
        let col = renamed(&sb, with_commit);
        write(&col, "new.yml", "n\n");
        assert_eq!(told(&sb, &col), one_file("api/r.yml", "renamed"));
        // Each way out that the text names.
        mv(&col, "renamed", "api");
        assert!(commits(&sb, &col));
        assert!(has(&sb, &col, "api/r.yml") && has(&sb, &col, "new.yml"));
        mv(&col, "api", "renamed");
        told(&sb, &col);
        fs::rename(col.join("renamed/.git"), sb.path().join("away.git")).unwrap();
        assert!(commits(&sb, &col));
        assert!(has(&sb, &col, "renamed/r.yml") && !has(&sb, &col, "api/r.yml"));
        assert!(clean(&sb, &col));
    }
}

#[test]
fn a_repository_in_a_renamed_folder_is_found_too() {
    let sb = Sandbox::new();
    let col = base_with(
        &sb,
        &[
            ("top/api/deep/r.yml", Some("r\n")),
            ("top/x.yml", Some("x\n")),
        ],
    );
    own_git(&sb, &col, "top/api", true);
    mv(&col, "top", "other");
    let want = one_file("top/api/deep/r.yml", "other/api");
    assert_eq!(told(&sb, &col), want);
    // Also when the collection is only a part of the repository.
    write(&col, "part/p.yml", "p\n");
    let got = commit_all(&col.join("part"), "m", &sb.options());
    assert!(
        matches!(&got, Err(CommitError::Held(text)) if *text == want),
        "{got:?}"
    );
}

#[test]
fn one_file_that_was_not_edited_is_enough() {
    let sb = Sandbox::new();
    let files = [("api/r.yml", Some("r\n")), ("api/s.yml", Some("s\n"))];
    let col = base_with(&sb, &files);
    own_git(&sb, &col, "api", false);
    mv(&col, "api", "renamed");
    write(&col, "renamed/r.yml", "edited\n");
    assert_eq!(told(&sb, &col), one_file("api/s.yml", "renamed"));
}

#[test]
fn several_files_are_counted() {
    let sb = Sandbox::new();
    let odd = "api/z \u{fc}'.yml";
    let files = [
        ("api/r.yml", Some("r\n")),
        ("api/s.yml", Some("s\n")),
        (odd, Some("z\n")),
    ];
    let col = base_with(&sb, &files);
    own_git(&sb, &col, "api", false);
    mv(&col, "api", "renamed");
    // Another folder with one of them adds nothing to the count.
    repository(&sb, &col, "zoo");
    write(&col, "zoo/r.yml", "r\n");
    assert_eq!(
        told(&sb, &col),
        "api/r.yml and 2 more files are missing from their place, and the same files are in \
         renamed, which is a git repository of its own and is not sent. Going on would delete them \
         for your team, so nothing is sent. If you renamed the folder, rename it back, or move \
         renamed/.git to a folder outside your collection's git repository. Either way, \
         everything in the folder is part of the next commit, so first move out what should stay \
         yours. If your team should lose the files, stage their deletions in Changes. Sync goes on by itself."
    );
    fs::remove_file(col.join("renamed/s.yml")).unwrap();
    assert!(told(&sb, &col).starts_with("api/r.yml and 1 more file are missing"));
}

#[test]
fn a_file_with_other_line_ends_on_disk_is_the_same_file() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[("api/r.yml", Some("r\n"))]);
    sb.git(&col, &["config", "core.autocrlf", "true"]);
    write(&col, "api/r.yml", "r\r\n");
    assert!(!commits(&sb, &col), "git has it with plain line ends");
    own_git(&sb, &col, "api", false);
    mv(&col, "api", "renamed");
    assert_eq!(told(&sb, &col), one_file("api/r.yml", "renamed"));
}

/// Nobody can tell whether it is the same file, and a deletion can't be taken back for the team.
#[cfg(unix)]
#[test]
fn a_file_that_git_cannot_read_stops_the_commit() {
    let sb = Sandbox::new();
    let col = renamed(&sb, false);
    let index = sb.git(&col, &["ls-files", "-s"]);
    let shut = crate::common::ModeGuard::set(col.join("renamed/r.yml"), 0);
    let got = commit_all(&col, "m", &sb.options());
    assert!(
        matches!(&got, Err(CommitError::Git(e)) if e.to_string().contains("r.yml")),
        "{got:?}"
    );
    drop(shut);
    assert_eq!(sb.git(&col, &["ls-files", "-s"]), index);
}

#[test]
fn a_submodule_moved_by_hand_stops_the_commit() {
    // The folder that is renamed, its new name, where the submodule is then.
    for (from, to, now) in [("d", "e", "e/sub"), ("d/sub", "d/new", "d/new")] {
        for moved_on in [false, true] {
            let sb = Sandbox::new();
            let col = with_submodule_at(&sb, "d/sub");
            edit(&sb, &col, &[("d/x.yml", Some("x\n"))]);
            if moved_on {
                write(&col, "d/sub/s.yml", "2\n");
                let commit = ["commit", "-q", "-a", "-m", "edit"];
                sb.git_ago(100, &col.join("d/sub"), &commit);
            }
            mv(&col, from, to);
            assert_eq!(told(&sb, &col), submodule("d/sub", now));
            mv(&col, to, from);
            sb.git(&col, &["mv", "d/sub", "moved"]);
            assert!(commits(&sb, &col));
            assert!(has(&sb, &col, "moved") && !has(&sb, &col, "d/sub"));
            assert!(clean(&sb, &col));
        }
    }
}

/// A pull moves only the pointer, so the copy on disk does not have the commit that git looks for.
#[test]
fn a_submodule_without_the_teams_new_commit_is_recognised() {
    for own_folder in [false, true] {
        let sb = Sandbox::new();
        let col = with_submodule_at(&sb, "d/sub");
        let lib = sb.path().join("lib");
        if own_folder {
            // As after `git submodule add` for a repository that was there already.
            fs::remove_dir_all(col.join("d/sub")).unwrap();
            sb.git(&col, &["clone", "-q", lib.to_str().unwrap(), "d/sub"]);
            assert!(clean(&sb, &col) && col.join("d/sub/.git").is_dir());
        }
        let new = edit(&sb, &lib, &[("s.yml", Some("2\n"))]);
        on_main(&sb, |seed| add_submodule(&sb, seed, "d/sub", &new));
        pull(&sb, &col, &sb.path().join("copies")).unwrap();
        mv(&col, "d", "e");
        assert_eq!(told(&sb, &col), submodule("d/sub", "e/sub"));
    }
}

/// The pointer in the index is newer than the copy, whose commit came in with the very first commit
/// or with a merge. By default git's log passes over what a merge changed.
#[test]
fn a_submodule_is_recognised_by_a_first_commit_and_by_a_merge() {
    for merged in [false, true] {
        let sb = Sandbox::new();
        let lib = repository(&sb, sb.path(), "lib");
        let col = sb.repo("col");
        sb.git(&col, &["config", "log.showRoot", "false"]);
        sb.git(&col, &["config", "log.diffMerges", "off"]);
        let points_to = |id: &str| {
            let entry = format!("160000,{id},d/sub");
            sb.git(&col, &["update-index", "--add", "--cacheinfo", &entry]);
        };
        if merged {
            edit(&sb, &col, &[("a.yml", Some("a\n"))]);
            sb.git(&col, &["switch", "-q", "-c", "side"]);
            edit(&sb, &col, &[("b.yml", Some("b\n"))]);
            sb.git(&col, &["switch", "-q", "main"]);
            edit(&sb, &col, &[("c.yml", Some("c\n"))]);
            sb.git(&col, &["merge", "-q", "--no-commit", "side"]);
        }
        points_to(&rev(&sb, &lib, "HEAD"));
        sb.git(&col, &["commit", "-q", "-m", "with the submodule"]);
        sb.git(&col, &["clone", "-q", lib.to_str().unwrap(), "d/sub"]);
        assert!(clean(&sb, &col));
        points_to(&edit(&sb, &lib, &[("n.yml", Some("2\n"))]));
        mv(&col, "d", "e");
        assert_eq!(told(&sb, &col), submodule("d/sub", "e/sub"), "{merged}");
    }
}

/// Its ids are longer, so the collection never had its commit, and git's log refuses to look.
#[test]
fn a_repository_with_other_ids_is_not_the_missing_submodule() {
    let sb = Sandbox::new();
    let col = with_submodule(&sb);
    let own = col.join("own");
    let init = ["init", "-q", "-b", "main", "--object-format=sha256", "own"];
    sb.git(&col, &init);
    write(&own, "n.yml", "n\n");
    sb.commit_all(&own, "own");
    fs::remove_dir_all(col.join("sub")).unwrap();
    assert!(commits(&sb, &col));
    assert!(!has(&sb, &col, "sub") && !has(&sb, &col, "own"));
}

#[test]
fn a_submodule_moved_with_git_never_stops() {
    let sb = Sandbox::new();
    let col = with_submodule(&sb);
    repository(&sb, &col, "own");
    sb.git(&col, &["mv", "sub", "moved"]);
    assert!(commits(&sb, &col));
    assert!(has(&sb, &col, "moved") && !has(&sb, &col, "sub") && !has(&sb, &col, "own"));
}

#[test]
fn a_staged_deletion_is_sent() {
    let sb = Sandbox::new();
    let col = renamed(&sb, true);
    told(&sb, &col);
    stage(&col, &[PathBuf::from("api/r.yml")], &sb.options()).unwrap();
    assert!(commits(&sb, &col));
    assert!(!has(&sb, &col, "api/r.yml") && !has(&sb, &col, "renamed"));
    assert_eq!(text(&col, "renamed/r.yml"), "r\n");

    let sb = Sandbox::new();
    let col = with_submodule(&sb);
    mv(&col, "sub", "moved");
    told(&sb, &col);
    stage(&col, &[PathBuf::from("sub")], &sb.options()).unwrap();
    assert!(commits(&sb, &col));
    assert!(!has(&sb, &col, "sub") && !has(&sb, &col, "moved"));
    assert_eq!(text(&col, "moved/s.yml"), "s\n");
}

/// What staging `paths` says as it stops. It staged and moved nothing.
fn not_staged(sb: &Sandbox, col: &Path, paths: &[&str]) -> String {
    let before = state(sb, col);
    let got = stage(col, paths, &sb.options());
    assert_eq!(state(sb, col), before);
    match got {
        Err(GitError::Unfinished(text)) => text,
        other => panic!("expected Unfinished, got {other:?}"),
    }
}

#[test]
fn staging_a_folder_around_both_places_stops() {
    let sb = Sandbox::new();
    let files = [
        ("top/api/r.yml", Some("r\n")),
        ("top/api/s.yml", Some("s\n")),
        ("top/x.yml", Some("x\n")),
    ];
    let col = base_with(&sb, &files);
    own_git(&sb, &col, "top/api", true);
    mv(&col, "top/api", "top/renamed");
    write(&col, "new.yml", "n\n");
    let several = "Nothing was staged: top/api/r.yml and 1 more file are missing from their place, \
                   and the same files are in top/renamed, which is a git repository of its own and \
                   is left out. Going on would stage only that they are gone. If you renamed the \
                   folder, rename it back, or move top/renamed/.git to a folder outside your \
                   collection's git repository. Either way, everything in the folder is \
                   part of the next commit, so first move out what should stay yours. If the \
                   files should go, stage each of them by its \
                   own name.";
    for path in [".", "top", "./top/"] {
        assert_eq!(not_staged(&sb, &col, &[path]), several, "{path}");
    }
    // The names in the text start at the collection, here `top`.
    let inside = several.replace("top/", "");
    assert_eq!(not_staged(&sb, &col.join("top"), &["."]), inside);
    // A file that is named is meant, and the other one still stops it.
    let opts = sb.options();
    let one = several
        .replace(
            "r.yml and 1 more file are missing from their place",
            "s.yml is missing from its place",
        )
        .replace("the same files are", "the same file is")
        .replace("that they are gone", "that it is gone")
        .replace(
            "the files should go, stage each of them",
            "the file should go, stage it",
        );
    let got = stage(&col, &[".", "top/api/r.yml"], &opts);
    assert!(
        matches!(&got, Err(GitError::Unfinished(text)) if *text == one),
        "{got:?}"
    );
    let done = stage(&col, &[".", "top/api/r.yml", "./top/api/s.yml"], &opts).unwrap();
    assert_eq!(done.repositories, [PathBuf::from("top/renamed")]);
    let staged = sb.git(&col, &["diff", "--cached", "--name-status", "--no-renames"]);
    assert_eq!(staged, "A\tnew.yml\nD\ttop/api/r.yml\nD\ttop/api/s.yml\n");
}

#[test]
fn a_path_in_the_moved_folder_does_not_hide_it() {
    for beside in [false, true] {
        let sb = Sandbox::new();
        let col = renamed(&sb, true);
        if beside {
            repository(&sb, &col, "other");
        }
        for given in [[".", "renamed/r.yml"], ["renamed/r.yml", "."]] {
            assert_eq!(
                not_staged(&sb, &col, &given),
                "Nothing was staged: api/r.yml is missing from its place, and the same file is in \
                 renamed, which is a git repository of its own and is left out. Going on would \
                 stage only that it is gone. If you renamed the folder, rename it back, or move \
                 renamed/.git to a folder outside your collection's git repository. Either way, \
                 everything in the folder is part of the next commit, so first move out what \
                 should stay yours. If the file should go, stage it by its own name."
            );
        }
    }
}

#[test]
fn staging_around_a_submodule_moved_by_hand_stops() {
    let sb = Sandbox::new();
    let col = with_submodule_at(&sb, "p/d/sub");
    edit(&sb, &col, &[("p/d/x.yml", Some("x\n"))]);
    mv(&col, "p/d", "p/e");
    for path in [".", "p"] {
        assert_eq!(
            not_staged(&sb, &col, &[path]),
            "Nothing was staged: the submodule p/d/sub is missing from its place, and its \
             repository is in p/e/sub, which is left out. Going on would stage only that it is \
             gone. Move it back to p/d/sub, then use git mv to move it. If it should go, run git rm \
             --cached p/d/sub in the top folder of your collection's git repository. If git asks \
             you to stage .gitmodules, do that first. Then try again."
        );
    }
    sb.git(&col, &["rm", "-q", "--cached", "p/d/sub"]);
    let done = stage(&col, &["."], &sb.options()).unwrap();
    assert_eq!(done.repositories, [PathBuf::from("p/e/sub")]);
}

/// Runs the command that `text` names, as a person who pastes it into a shell in `top`.
#[cfg(unix)]
fn run_named(sb: &Sandbox, top: &Path, text: &str) -> bool {
    let (_, rest) = text.split_once("run git ").expect("a command");
    let (command, _) = rest.split_once(" in the top folder").expect("its end");
    let mut sh = std::process::Command::new("sh");
    sh.args(["-c", &format!("git {command}")]).current_dir(top);
    sh.envs(sb.env()).output().unwrap().status.success()
}

/// With a changed `.gitmodules` git first wants that staged, as the text says.
#[cfg(unix)]
#[test]
fn the_command_for_a_moved_submodule_lets_the_commit_go_on() {
    for path in ["d/sub", "d/it's mine"] {
        for changed in [false, true] {
            let sb = Sandbox::new();
            let col = with_submodule_at(&sb, path);
            mv(&col, "d", "e");
            if changed {
                write(&col, ".gitmodules", "");
            }
            let now = path.replace("d/", "e/");
            let text = told(&sb, &col);
            assert_eq!(text, submodule(path, &now));
            if changed {
                assert!(!run_named(&sb, &col, &text));
                sb.git(&col, &["add", ".gitmodules"]);
            }
            assert!(run_named(&sb, &col, &text), "{text}");
            assert!(commits(&sb, &col));
            assert!(!has(&sb, &col, path) && !has(&sb, &col, &now));
            assert_eq!(self::text(&col, &format!("{now}/s.yml")), "s\n");
        }
    }
}

/// A person types the names as the collection shows them; only the command for the repository's
/// top folder needs the whole path.
#[cfg(unix)]
#[test]
fn a_collection_in_a_subfolder_names_its_own_paths() {
    let sb = Sandbox::new();
    let top = base_with(&sb, &[("col/api/r.yml", Some("r\n"))]);
    let col = top.join("col");
    own_git(&sb, &top, "col/api", true);
    mv(&col, "api", "renamed");
    let text = not_staged(&sb, &col, &["."]);
    let start = "Nothing was staged: api/r.yml is missing from its place, and the same file is in \
                 renamed, which is";
    assert!(text.starts_with(start), "{text}");
    assert!(text.contains("or move renamed/.git to"), "{text}");
    assert!(!text.contains("col/"), "{text}");
    // The commit that sync makes is about the whole repository.
    assert_eq!(told(&sb, &top), one_file("col/api/r.yml", "col/renamed"));
    stage(&col, &["api/r.yml"], &sb.options()).unwrap();
    let done = stage(&col, &["."], &sb.options()).unwrap();
    assert_eq!(done.repositories, [PathBuf::from("renamed")]);

    let sb = Sandbox::new();
    let top = with_submodule_at(&sb, "col/d/sub");
    let col = top.join("col");
    mv(&col, "d", "e");
    let text = not_staged(&sb, &col, &["."]);
    let start = "Nothing was staged: the submodule d/sub is missing from its place, and its \
                 repository is in e/sub,";
    assert!(text.starts_with(start), "{text}");
    assert!(text.contains("Move it back to d/sub,"), "{text}");
    assert!(
        text.contains("git rm --cached col/d/sub in the top folder"),
        "{text}"
    );
    assert!(run_named(&sb, &top, &text));
    let done = stage(&col, &["."], &sb.options()).unwrap();
    assert_eq!(done.repositories, [PathBuf::from("e/sub")]);
}

/// Neither path alone has the old place and the new one, so what is staged is what was asked for.
#[test]
fn staging_only_one_of_the_places_goes_on() {
    let sb = Sandbox::new();
    let col = renamed(&sb, true);
    write(&col, "other/new.yml", "n\n");
    mv(&col, "renamed", "other/renamed");
    let done = stage(&col, &["other"], &sb.options()).unwrap();
    assert_eq!(done.repositories, [PathBuf::from("other/renamed")]);
    let done = stage(&col, &["api"], &sb.options()).unwrap();
    assert!(done.repositories.is_empty());
    let staged = sb.git(&col, &["diff", "--cached", "--name-status", "--no-renames"]);
    assert_eq!(staged, "D\tapi/r.yml\nA\tother/new.yml\n");
}

/// Without its list nobody could say which folders have to stay out.
#[cfg(unix)]
#[test]
fn a_failed_list_stages_nothing() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[]);
    repository(&sb, &col, "own");
    let (opts, _) = crate::git_sync::wrapped(&sb, "listing", "--exclude-standard", "exit 3", "");
    let got = stage(&col, &["."], &opts);
    assert!(matches!(got, Err(GitError::Failed { .. })), "{got:?}");
    assert!(
        sb.git(&col, &["diff", "--cached", "--name-only"])
            .is_empty()
    );
}

#[test]
fn a_deletion_that_has_nothing_to_do_with_it_is_sent() {
    // What the team has, what my repository has in the same place.
    for (theirs, mine) in [("x\n", None), ("x\n", Some("other\n")), ("", Some(""))] {
        let sb = Sandbox::new();
        let col = base_with(&sb, &[("api/r.yml", Some(theirs))]);
        repository(&sb, &col, "own");
        if let Some(mine) = mine {
            write(&col, "own/r.yml", mine);
        }
        fs::remove_dir_all(col.join("api")).unwrap();
        assert!(commits(&sb, &col), "{theirs:?}, {mine:?}");
        assert!(!has(&sb, &col, "api/r.yml") && !has(&sb, &col, "own"));
    }
}

#[test]
fn a_worktree_of_the_collection_inside_it_does_not_stop_a_deletion() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[("api/r.yml", Some("r\n"))]);
    sb.git(&col, &["worktree", "add", "-q", "-b", "wt", "wt"]);
    fs::remove_file(col.join("api/r.yml")).unwrap();
    assert!(commits(&sb, &col));
    assert!(!has(&sb, &col, "api/r.yml"));
    assert_eq!(text(&col, "wt/api/r.yml"), "r\n");
}

/// It has every file of the collection, so one with a twin higher up lies there as if moved.
#[test]
fn a_copy_of_the_collection_inside_it_is_no_place_for_moved_files() {
    for clone in [false, true] {
        let sb = Sandbox::new();
        let files = [("LICENSE", Some("l\n")), ("x/y/LICENSE", Some("l\n"))];
        let col = base_with(&sb, &files);
        // By name, since `add -A` would take the copy in.
        let commit_one = |rel: &str| {
            write(&col, rel, "r\n");
            sb.git(&col, &["add", rel]);
            sb.git(&col, &["commit", "-q", "-m", "one"]);
        };
        if clone {
            sb.git(&col, &["clone", "-q", ".", "copy"]);
            // It is behind by then.
            commit_one("later.yml");
        } else {
            sb.git(&col, &["worktree", "add", "-q", "-b", "wt", "copy"]);
        }
        fs::remove_dir_all(col.join("x")).unwrap();
        assert!(commits(&sb, &col), "clone: {clone}");
        assert!(has(&sb, &col, "LICENSE") && !has(&sb, &col, "x/y/LICENSE"));
        assert!(!has(&sb, &col, "copy"));
        // A folder that was moved is still found beside it.
        commit_one("api/r.yml");
        own_git(&sb, &col, "api", true);
        mv(&col, "api", "renamed");
        assert_eq!(told(&sb, &col), one_file("api/r.yml", "renamed"));
    }
}

/// Its first commit is one of the collection's, which doesn't make it a copy of the collection.
#[test]
fn a_repository_that_was_merged_into_the_collection_is_no_copy_of_it() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[]);
    let lib = repository(&sb, sb.path(), "lib");
    sb.git(&col, &["fetch", "-q", lib.to_str().unwrap(), "main"]);
    let merge = [
        "merge",
        "-q",
        "-s",
        "ours",
        "--no-commit",
        "--allow-unrelated-histories",
    ];
    sb.git(&col, &[&merge[..], &["FETCH_HEAD"]].concat());
    sb.git(&col, &["read-tree", "--prefix=api/", "-u", "FETCH_HEAD"]);
    sb.git(&col, &["commit", "-q", "-m", "join"]);
    fs::rename(lib.join(".git"), col.join("api/.git")).unwrap();
    assert!(clean(&sb, &col));
    mv(&col, "api", "renamed");
    assert_eq!(told(&sb, &col), one_file("api/n.yml", "renamed"));
}

#[cfg(unix)]
#[test]
fn a_folder_that_cannot_be_opened_is_named() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[("api/deep/r.yml", Some("r\n"))]);
    own_git(&sb, &col, "api", false);
    mv(&col, "api", "renamed");
    let shut = crate::common::ModeGuard::set(col.join("renamed/deep"), 0);
    let got = commit_all(&col, "m", &sb.options());
    assert!(
        matches!(&got, Err(CommitError::Git(e)) if e.to_string().contains("renamed/deep/r.yml")),
        "{got:?}"
    );
    drop(shut);
    assert!(has(&sb, &col, "api/deep/r.yml"));
}

#[cfg(unix)]
#[test]
fn git_is_asked_for_missing_files_only_beside_a_repository() {
    use crate::git_sync::{logged, wrapped};
    for beside in [false, true] {
        let sb = Sandbox::new();
        let col = base_with(&sb, &[]);
        if beside {
            repository(&sb, &col, "own");
        }
        write(&col, "new.yml", "n\n");
        let (opts, log) = wrapped(&sb, "committing", "none", ":", "");
        assert!(commit_all(&col, "m", &opts).unwrap().is_some());
        let log = logged(&log);
        let asked = log.lines().filter(|l| l.contains(" diff-files "));
        assert_eq!(asked.count(), usize::from(beside), "{log}");
        assert!(
            !log.contains("hash-object") && !log.contains("cat-file"),
            "{log}"
        );
    }
}
