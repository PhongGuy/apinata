//! A file on one side and a folder of the same name on the other: the pull stops and names it, and
//! neither side is dropped.

use super::case_pairs::{pulled, refused_by, squashed, start, theirs, told, wait_for};
use super::half_done::{snapshot, text};
use super::own_files::on_main;
use super::*;
use crate::rewritten_history::{rewrite, shared};

use apinata_core::commit_all;
use apinata_core::team::{ClashError, Role};

type Files<'a> = &'a [(&'a str, Option<&'a str>)];

pub(super) fn rename_mine(name: &str) -> String {
    format!(
        "You and your team both have {name}, but only one of them is a folder. Nothing was \
         changed. Rename yours, then try again."
    )
}

/// Commits `files` here. A folder that a deletion leaves empty goes too, so a file can follow.
pub(super) fn commit_mine(sb: &Sandbox, col: &Path, files: Files<'_>) {
    for (rel, text) in files {
        if let Some(text) = text {
            write(col, rel, text);
            continue;
        }
        fs::remove_file(col.join(rel)).unwrap();
        if let Some((folder, _)) = rel.rsplit_once('/') {
            let _ = fs::remove_dir(col.join(folder));
        }
    }
    sb.commit_all(col, "mine");
}

/// Nothing of a conflict was kept outside the repository.
pub(super) fn nothing_kept(sb: &Sandbox) -> bool {
    let kept = ["copies", "copies.deleted"];
    kept.iter().all(|dir| !sb.path().join(dir).exists())
}

#[test]
fn a_file_and_a_folder_of_one_name_are_refused() {
    // The base, my commit, the team's, the name I am told.
    let rows: [(Files<'_>, Files<'_>, Files<'_>, &str); 8] = [
        (
            &[],
            &[("a/x", Some("mine\n"))],
            &[("a", Some("theirs\n"))],
            "a",
        ),
        (
            &[],
            &[("a", Some("mine\n"))],
            &[("a/x", Some("theirs\n"))],
            "a",
        ),
        (
            &[],
            &[("a/b/x", Some("mine\n"))],
            &[("a/b", Some("theirs\n"))],
            "a/b",
        ),
        // Theirs would win on `a/x` alone, but my new file takes the place of their `a`.
        (
            &[("a/x", Some("base\n"))],
            &[("a/x", Some("mine\n")), ("a/n", Some("mine\n"))],
            &[("a/x", None), ("a", Some("theirs\n"))],
            "a",
        ),
        (
            &[("a/x", Some("base\n"))],
            &[("a/x", None), ("a", Some("mine\n"))],
            &[("a/x", Some("theirs\n"))],
            "a",
        ),
        (
            &[("a/x", Some("base\n"))],
            &[("a/x", None), ("a", Some("mine\n"))],
            &[("a/n", Some("theirs\n"))],
            "a",
        ),
        (
            &[("a", Some("base\n"))],
            &[("a", None), ("a/x", Some("mine\n"))],
            &[("a", Some("theirs\n"))],
            "a",
        ),
        // Two at once: the first in path order is named.
        (
            &[],
            &[("a/x", Some("mine\n")), ("c", Some("mine\n"))],
            &[("a", Some("theirs\n")), ("c/x", Some("theirs\n"))],
            "a",
        ),
    ];
    for (base, mine, team, name) in rows {
        for conflict in [false, true] {
            let sb = Sandbox::new();
            let col = base_with(&sb, &[&[("b.txt", Some("base\n"))][..], base].concat());
            let beside = |text| {
                if conflict {
                    vec![("b.txt", Some(text))]
                } else {
                    vec![]
                }
            };
            commit_mine(&sb, &col, &[&beside("mine\n")[..], mine].concat());
            theirs(&sb, &[&beside("theirs\n")[..], team].concat());
            for _ in 0..2 {
                refused_by(pulled, &sb, &col, &rename_mine(name));
                assert!(nothing_kept(&sb), "{mine:?} against {team:?}");
            }
        }
    }
}

#[test]
fn their_link_or_submodule_is_not_replaced() {
    for mode in ["120000", "160000"] {
        let sb = Sandbox::new();
        let col = base_with(&sb, &[]);
        commit_mine(&sb, &col, &[("a/x", Some("mine\n"))]);
        on_main(&sb, |seed| {
            let id = match mode {
                "120000" => rev(&sb, seed, "HEAD:a.txt"),
                _ => "1".repeat(40),
            };
            let entry = format!("{mode},{id},a");
            sb.git(seed, &["update-index", "--add", "--cacheinfo", &entry]);
        });
        refused_by(pulled, &sb, &col, &rename_mine("a"));
        assert!(nothing_kept(&sb), "{mode}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_name_that_is_not_utf8_is_refused_too() {
    use std::os::unix::ffi::OsStrExt as _;
    let odd = std::ffi::OsStr::from_bytes(b"\xff");
    let sb = Sandbox::new();
    let col = base_with(&sb, &[]);
    fs::create_dir(col.join(odd)).unwrap();
    fs::write(col.join(odd).join("x"), "mine\n").unwrap();
    sb.commit_all(&col, "mine");
    on_main(&sb, |seed| {
        fs::write(seed.join(odd), "theirs\n").unwrap();
        sb.git(seed, &["add", "-A"]);
    });
    refused_by(pulled, &sb, &col, &rename_mine("\u{fffd}"));
}

#[test]
fn a_folder_that_both_sides_made_from_a_file_goes_through() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[("a", Some("base\n")), ("b.txt", Some("base\n"))]);
    let mine = [
        ("a", None),
        ("a/x", Some("mine\n")),
        ("b.txt", Some("mine\n")),
    ];
    commit_mine(&sb, &col, &mine);
    let team = [
        ("a", None),
        ("a/y", Some("theirs\n")),
        ("b.txt", Some("theirs\n")),
    ];
    theirs(&sb, &team);
    let RebasePulled::Conflicted { paths, .. } = pulled(&sb, &col).unwrap() else {
        panic!("expected a conflict");
    };
    assert_eq!(kinds(&paths), [("b.txt", ConflictKind::BothChanged)]);
    assert_eq!(text(&col, "a/x"), "mine\n");
    assert_eq!(text(&col, "a/y"), "theirs\n");
    assert!(clean(&sb, &col));
}

// The wrapped git takes a file out of the new tree, which no name of mine explains.
#[cfg(unix)]
#[test]
fn a_file_of_theirs_that_is_gone_for_no_known_reason_stops_the_pull() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[("b.txt", Some("base\n"))]);
    commit_mine(
        &sb,
        &col,
        &[("b.txt", Some("mine\n")), ("c.txt", Some("mine\n"))],
    );
    theirs(&sb, &[("b.txt", Some("theirs\n"))]);
    let git = crate::git_support::real_git();
    let drop = format!("'{}' update-index --force-remove a.txt", git.display());
    // The command is the last argument, and the wrapper looks for one with a space after it.
    let on = "write-tree\"|*\" none";
    let opts = crate::git_sync::wrapped(&sb, "dropping", on, &drop, "").0;
    let before = (rev(&sb, &col, "HEAD"), snapshot(&col));
    let got = rebase_pull(&col, &sb.path().join("copies"), &CancelFlag::new(), &opts);
    assert_eq!(
        told(got),
        "The pull would have dropped a.txt, which your team has, so nothing was changed."
    );
    assert_eq!((rev(&sb, &col, "HEAD"), snapshot(&col)), before);
    assert!(clean(&sb, &col) && nothing_kept(&sb));
}

/// A clone where both sides changed `b.txt`, and where `a` is a submodule that git was told to
/// leave out of its lists. `mine` stages what I did with it; the team moved it when `moved`.
fn beside_a_submodule(sb: &Sandbox, mine: impl Fn(&Path), moved: bool) -> PathBuf {
    let rules = "[submodule \"a\"]\n\tpath = a\n\turl = ./a\n\tignore = all\n";
    let col = base_with(sb, &[]);
    on_main(sb, |seed| {
        write(seed, ".gitmodules", rules);
        write(seed, "b.txt", "base\n");
        sb.git(seed, &["add", ".gitmodules", "b.txt"]);
        put_submodule(sb, seed, "1");
    });
    sb.git(&col, &["pull", "-q", "--ff-only"]);
    write(&col, "b.txt", "mine\n");
    sb.git(&col, &["add", "b.txt"]);
    mine(&col);
    sb.git(&col, &["commit", "-q", "-m", "mine"]);
    on_main(sb, |seed| {
        write(seed, "b.txt", "theirs\n");
        sb.git(seed, &["add", "b.txt"]);
        if moved {
            put_submodule(sb, seed, "2");
        }
    });
    col
}

/// Stages `a` as a submodule at the commit whose id is `digit` 40 times.
pub(super) fn put_submodule(sb: &Sandbox, repo: &Path, digit: &str) {
    let entry = format!("160000,{},a", digit.repeat(40));
    sb.git(repo, &["update-index", "--add", "--cacheinfo", &entry]);
}

/// Stages the file `rel` in the place of the submodule `a`.
fn replace_submodule(sb: &Sandbox, col: &Path, rel: &str) {
    sb.git(col, &["update-index", "--force-remove", "a"]);
    fs::remove_dir(col.join("a")).unwrap();
    write(col, rel, "mine\n");
    sb.git(col, &["add", rel]);
}

/// The pull clashes on exactly `want`, and git has nothing left to commit.
fn clashes(sb: &Sandbox, col: &Path, want: &[&str]) {
    let RebasePulled::Conflicted { paths, .. } = pulled(sb, col).unwrap() else {
        panic!("expected a conflict");
    };
    let want: Vec<_> = want
        .iter()
        .map(|path| (*path, ConflictKind::BothChanged))
        .collect();
    assert_eq!(kinds(&paths), want);
    assert!(clean(sb, col));
}

#[test]
fn my_folder_in_place_of_a_submodule_they_moved_is_refused() {
    let sb = Sandbox::new();
    let col = beside_a_submodule(&sb, |col| replace_submodule(&sb, col, "a/x"), true);
    refused_by(pulled, &sb, &col, &rename_mine("a"));
    assert!(nothing_kept(&sb));
}

#[test]
fn my_folder_in_place_of_an_unchanged_submodule_goes_through() {
    let sb = Sandbox::new();
    let col = beside_a_submodule(&sb, |col| replace_submodule(&sb, col, "a/x"), false);
    clashes(&sb, &col, &["b.txt"]);
    assert_eq!(text(&col, "a/x"), "mine\n");
    assert_eq!(sb.git(&col, &["show", "HEAD:a/x"]), "mine\n");
}

#[test]
fn a_submodule_that_only_i_moved_is_sent() {
    let sb = Sandbox::new();
    let col = beside_a_submodule(&sb, |col| put_submodule(&sb, col, "3"), false);
    clashes(&sb, &col, &["b.txt"]);
    assert_eq!(rev(&sb, &col, "HEAD:a"), "3".repeat(40));
}

#[test]
fn my_file_in_place_of_a_submodule_they_moved_is_a_clash() {
    let sb = Sandbox::new();
    let col = beside_a_submodule(&sb, |col| replace_submodule(&sb, col, "a"), true);
    clashes(&sb, &col, &["a", "b.txt"]);
    assert_eq!(rev(&sb, &col, "HEAD:a"), "2".repeat(40));
    assert_eq!(text(sb.path(), "copies/a"), "mine\n");
}

// A submodule has no text to keep as a copy, so theirs stays without a clash.
#[test]
fn a_hidden_submodule_that_both_moved_stays_theirs() {
    let sb = Sandbox::new();
    let col = beside_a_submodule(&sb, |col| put_submodule(&sb, col, "3"), true);
    clashes(&sb, &col, &["b.txt"]);
    assert_eq!(rev(&sb, &col, "HEAD:a"), "2".repeat(40));
}

#[test]
fn a_refusal_leaves_nothing_behind() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[]);
    commit_mine(&sb, &col, &[("a/x", Some("mine\n"))]);
    theirs(&sb, &[("a", Some("theirs\n"))]);
    assert_eq!(told(pulled(&sb, &col)), rename_mine("a"));

    let names = fs::read_dir(col.join(".git")).unwrap();
    let names = names.map(|entry| entry.unwrap().file_name().into_string().unwrap());
    let ours: Vec<_> = names
        .filter(|name| name.starts_with("apinata-replay-") || name.starts_with("apinata-move-"))
        .collect();
    assert!(ours.is_empty(), "{ours:?}");
    let list = sb.git(&col, &["worktree", "list", "--porcelain"]);
    let trees = list.lines().filter(|line| line.starts_with("worktree "));
    assert_eq!(trees.count(), 1, "{list}");
    // Every pull notes the team's last tip below `team/`.
    let refs = ["for-each-ref", "--format=%(refname)", "refs/apinata"];
    let refs = sb.git(&col, &refs);
    let ours = refs
        .lines()
        .filter(|name| !name.starts_with("refs/apinata/team/"));
    assert_eq!(ours.collect::<Vec<_>>(), ["refs/apinata/pre-sync"]);
    assert!(no_rebase_left(&col));
}

/// What a push would send, renames as a delete and an add.
pub(super) fn sent(sb: &Sandbox, col: &Path) -> String {
    let args = [
        "diff",
        "--name-status",
        "--no-renames",
        "origin/main",
        "HEAD",
    ];
    sb.git(col, &args)
}

/// The base, my commit, theirs, then my file after `a` became `b`, and what I would send.
type Renamed<'a> = (
    Files<'a>,
    Files<'a>,
    (&'a str, Option<&'a str>),
    &'a str,
    &'a str,
);

#[test]
fn renaming_mine_lets_the_pull_through() {
    let rows: [Renamed<'_>; 3] = [
        (
            &[],
            &[("a/x", Some("mine\n"))],
            ("a", Some("theirs\n")),
            "b/x",
            "A\tb/x\n",
        ),
        (
            &[],
            &[("a", Some("mine\n"))],
            ("a/x", Some("theirs\n")),
            "b",
            "A\tb\n",
        ),
        (
            &[("a/x", Some("base\n"))],
            &[("a/x", None), ("a", Some("mine\n"))],
            ("a/n", Some("theirs\n")),
            "b",
            "D\ta/x\nA\tb\n",
        ),
    ];
    for (base, mine, team, moved, want) in rows {
        let sb = Sandbox::new();
        let col = base_with(&sb, base);
        commit_mine(&sb, &col, mine);
        theirs(&sb, &[team]);
        assert_eq!(told(pulled(&sb, &col)), rename_mine("a"));
        fs::rename(col.join("a"), col.join("b")).unwrap();
        assert!(commit_all(&col, "m", &sb.options()).unwrap().is_some());

        let got = pulled(&sb, &col).unwrap();
        assert!(
            matches!(got, RebasePulled::Rebased { unpushed: 1, .. }),
            "{got:?}"
        );
        assert_eq!(text(&col, moved), "mine\n");
        assert_eq!(text(&col, team.0), "theirs\n");
        assert_eq!(sent(&sb, &col), want);
        assert!(clean(&sb, &col) && nothing_kept(&sb));
        assert!(commit_all(&col, "m", &sb.options()).unwrap().is_none());
    }
}

#[test]
fn sync_names_the_folder_and_goes_on_after_a_rename_and_retry() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[]);
    commit_mine(&sb, &col, &[("a/x", Some("mine\n"))]);
    theirs(&sb, &[("a", Some("theirs\n"))]);
    let sync = start(&sb, &col, Role::Write);
    wait_for(&sync, Some(&rename_mine("a")));
    fs::rename(col.join("a"), col.join("b")).unwrap();
    sync.retry();
    wait_for(&sync, None);
    let origin = sb.path().join("origin.git");
    let has = |name: &str| sb.git(&origin, &["show", &format!("main:{name}")]);
    assert_eq!((has("a"), has("b/x")), ("theirs\n".into(), "mine\n".into()));
}

#[test]
fn a_reader_is_told_to_ask_for_another_name() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[]);
    commit_mine(&sb, &col, &[("a/x", Some("mine\n"))]);
    let local = rev(&sb, &col, "HEAD");
    theirs(&sb, &[("a", Some("theirs\n"))]);
    let sync = start(&sb, &col, Role::Read);
    let ask = "You and your team both have a, but only one of them is a folder. Nothing was \
               changed. Ask a teammate to rename theirs, then try again.";
    wait_for(&sync, Some(ask));
    assert_eq!(rev(&sb, &col, "HEAD"), local);
    assert_eq!(text(&col, "a/x"), "mine\n");
}

#[test]
fn a_squash_is_refused_too_and_keeps_one_commit() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[]);
    commit_mine(&sb, &col, &[("c.txt", Some("s3cr3t\n"))]);
    commit_mine(
        &sb,
        &col,
        &[("c.txt", Some("fixed\n")), ("a/x", Some("mine\n"))],
    );
    theirs(&sb, &[("a", Some("theirs\n"))]);
    let files = snapshot(&col);
    assert_eq!(told(squashed(&sb, &col)), rename_mine("a"));
    assert_eq!(snapshot(&col), files);
    assert!(clean(&sb, &col) && nothing_kept(&sb));
    let count = ["rev-list", "--count", "origin/main..HEAD"];
    assert_eq!(sb.git(&col, &count), "1\n");

    fs::rename(col.join("a"), col.join("b")).unwrap();
    assert!(commit_all(&col, "m", &sb.options()).unwrap().is_some());
    pulled(&sb, &col).unwrap();
    let log = sb.git(&col, &["log", "-p", "--format=%h", "origin/main..HEAD"]);
    assert!(log.contains("fixed") && !log.contains("s3cr3t"), "{log}");
}

#[test]
fn a_replaced_history_is_refused_too_until_i_rename_mine() {
    let sb = Sandbox::new();
    let col = shared(&sb);
    commit_mine(&sb, &col, &[("a/x", Some("mine\n"))]);
    rewrite(&sb, "last");
    theirs(&sb, &[("a", Some("theirs\n"))]);
    refused_by(pulled, &sb, &col, &rename_mine("a"));
    assert!(nothing_kept(&sb));

    fs::rename(col.join("a"), col.join("b")).unwrap();
    assert!(commit_all(&col, "m", &sb.options()).unwrap().is_some());
    let got = pulled(&sb, &col).unwrap();
    assert!(
        matches!(&got, RebasePulled::Rewritten { files: 2, conflicts, .. } if conflicts.is_empty()),
        "{got:?}"
    );
    assert_eq!(text(&col, "a"), "theirs\n");
    // What the team removed stays gone.
    assert_eq!(sent(&sb, &col), "A\tb/x\n");
    assert!(clean(&sb, &col) && nothing_kept(&sb));
}

#[test]
fn my_edit_in_a_folder_they_made_a_file_is_kept_and_can_come_back() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[("a/x", Some("base\n"))]);
    commit_mine(&sb, &col, &[("a/x", Some("mine\n"))]);
    let tip = theirs(&sb, &[("a/x", None), ("a", Some("theirs\n"))]);
    let RebasePulled::Conflicted { to, paths } = pulled(&sb, &col).unwrap() else {
        panic!("expected a conflict");
    };
    assert_eq!(to, tip);
    assert_eq!(kinds(&paths), [("a/x", ConflictKind::DeletedRemotely)]);
    assert_eq!(text(&col, "a"), "theirs\n");

    let copies = ConflictCopies::new(sb.path().join("copies"));
    let refused = copies.use_mine(&col, "a/x");
    assert!(matches!(refused, Err(ClashError::NotAFile)), "{refused:?}");
    fs::rename(col.join("a"), col.join("other")).unwrap();
    copies.use_mine(&col, "a/x").unwrap();
    assert_eq!(text(&col, "a/x"), "mine\n");
    assert_eq!(text(&col, "other"), "theirs\n");
}
