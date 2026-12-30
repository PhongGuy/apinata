//! What two histories come to: each test makes its commits from scratch, so that merges, several
//! merge bases and none at all are as easy to write as a line of commits.

#[cfg(unix)]
use super::case_pairs::signs_with;
use super::case_pairs::{pulled, squashed, told};
use super::file_against_folder::{commit_mine, nothing_kept, put_submodule, rename_mine, sent};
use super::half_done::{snapshot, text};
use super::own_files::on_main;
use super::*;
use crate::git_sync::unborn;
use crate::rewritten_history::{SECRET, send, sent as on_server};

use apinata_core::{commit_all, push};

type Files<'a> = &'a [(&'a str, &'a str)];

/// A commit: all of its files, and its parents as places in the list.
type Made<'a> = (Files<'a>, &'a [usize]);

const LONG: &str = "1\n2\n3\n4\n5\n6\n7\n8\n";

/// Git's mode, id and name of a file. A name can start with another mode, as in `100755:run`, and
/// the text of a submodule is the digit that its commit is made of.
fn stored<'a>(sb: &Sandbox, col: &Path, file: &(&'a str, &str)) -> (&'a str, String, &'a str) {
    let (mode, name) = file.0.split_once(':').unwrap_or(("100644", file.0));
    if mode == "160000" {
        return (mode, file.1.repeat(40), name);
    }
    write(sb.path(), "blob", file.1);
    let blob = sb.path().join("blob");
    let id = sb.git(col, &["hash-object", "-w", blob.to_str().unwrap()]);
    (mode, id.trim().to_owned(), name)
}

/// A clone at the last commit but one of `commits`, whose team is at the last one, and that tip.
fn clone_of(sb: &Sandbox, commits: &[Made<'_>]) -> (PathBuf, String) {
    let col = base_with(sb, &[]);
    sb.git(&col, &["rm", "-rq", "."]);
    let mut ids: Vec<String> = Vec::new();
    for (at, (files, parents)) in commits.iter().enumerate() {
        sb.git(&col, &["read-tree", "--empty"]);
        for file in *files {
            let (mode, id, name) = stored(sb, &col, file);
            let entry = format!("{mode},{id},{name}");
            sb.git(&col, &["update-index", "--add", "--cacheinfo", &entry]);
        }
        let tree = sb.git(&col, &["write-tree"]);
        let message = format!("c{at}");
        let mut args = vec!["commit-tree", tree.trim(), "-m", &message];
        for parent in *parents {
            args.extend(["-p", &ids[*parent]]);
        }
        let id = sb.git(&col, &args);
        ids.push(id.trim().to_owned());
    }
    let [.., mine, team] = &ids[..] else {
        panic!("two tips are needed");
    };
    sb.git(&col, &["reset", "-q", "--hard", mine]);
    let to_main = format!("{team}:refs/heads/main");
    sb.git(&col, &["push", "-q", "-f", "origin", &to_main]);
    assert!(clean(sb, &col));
    (col, team.clone())
}

/// The branch and the disk hold exactly `want`.
fn holds(sb: &Sandbox, col: &Path, want: Files<'_>) {
    let names = sb.git(col, &["ls-files"]);
    let got: Vec<_> = names.lines().map(|name| (name, text(col, name))).collect();
    let want: Vec<_> = want
        .iter()
        .map(|(name, t)| (*name, (*t).to_owned()))
        .collect();
    assert_eq!(got, want);
    assert!(clean(sb, col));
    assert!(commit_all(col, "m", &sb.options()).unwrap().is_none());
}

/// The pull shows exactly the clashes `want` and ends with `files`, one commit at most above `tip`.
fn clashes(sb: &Sandbox, col: &Path, tip: &str, want: &[(&str, ConflictKind)], files: Files<'_>) {
    let local = rev(sb, col, "HEAD");
    let got = pulled(sb, col).unwrap();
    let RebasePulled::Conflicted { to, paths } = &got else {
        panic!("expected the fallback, got {got:?}");
    };
    assert_eq!(kinds(paths), want);
    assert_eq!(*to, rev(sb, col, "HEAD"));
    assert!(to == tip || rev(sb, col, "HEAD^") == tip);
    assert_eq!(rev(sb, col, "refs/apinata/pre-sync"), local);
    holds(sb, col, files);
}

/// Two merge bases: the team added `x`, I added `y`, and both sides merged the two. Then I made
/// `mine` of it and the team `team`.
fn both_merged<'a>(mine: Files<'a>, team: Files<'a>) -> [Made<'a>; 7] {
    let merged: Files<'a> = &[("k", "k\n"), ("x", "x\n"), ("y", "y\n")];
    [
        (&[("k", "k\n")], &[]),
        (&[("k", "k\n"), ("x", "x\n")], &[0]),
        (&[("k", "k\n"), ("y", "y\n")], &[0]),
        (merged, &[2, 1]),
        (merged, &[1, 2]),
        (mine, &[3]),
        (team, &[4]),
    ]
}

// Git names one of the two bases, so each file is taken back once.
#[test]
fn what_the_team_took_back_stays_away_after_a_clash() {
    let mine: Files<'_> = &[("k", "mine\n"), ("m", "m\n"), ("x", "x\n"), ("y", "y\n")];
    for (team, gone, want) in [
        (
            &[("k", "theirs\n"), ("x", "x\n")][..],
            "y",
            &[("k", "theirs\n"), ("m", "m\n"), ("x", "x\n")][..],
        ),
        (
            &[("k", "theirs\n"), ("y", "y\n")],
            "x",
            &[("k", "theirs\n"), ("m", "m\n"), ("y", "y\n")],
        ),
    ] {
        let sb = Sandbox::new();
        let (col, tip) = clone_of(&sb, &both_merged(mine, team));
        let bases = sb.git(&col, &["merge-base", "--all", "HEAD", &tip]);
        assert_eq!(bases.lines().count(), 2);
        let shown = [
            ("k", ConflictKind::BothChanged),
            (gone, ConflictKind::DeletedRemotely),
        ];
        clashes(&sb, &col, &tip, &shown, want);
        assert_eq!(text(&sb.path().join("copies"), gone), format!("{gone}\n"));
    }
}

/// Whatever a pull that failed could have touched.
fn state(sb: &Sandbox, col: &Path) -> impl PartialEq + std::fmt::Debug + use<> {
    (rev(sb, col, "HEAD"), snapshot(col), nothing_kept(sb))
}

const APART: &str = "Your copy and the team's have no commit in common, so they can't be joined. \
     Nothing was changed. Close Apinata and copy this folder to another place. Then run git reset \
     --hard \"@{u}\" in this folder and put back only what you changed.";

#[test]
fn histories_without_a_shared_commit_are_refused() {
    let rows: [&[Made<'_>]; 3] = [
        // The team removed `s` by rewriting its history; my copy still has it.
        &[
            (&[("k", "k\n"), ("s", "s3cr3t\n")], &[]),
            (&[("k", "k\n")], &[]),
            (&[("k", "k\n"), ("m", "m\n"), ("s", "s3cr3t\n")], &[0]),
            (&[("k", "k\n"), ("t", "t\n")], &[1]),
        ],
        // I took back a change that the team has.
        &[
            (&[("f", "old\n")], &[]),
            (&[("f", "same\n")], &[0]),
            (&[("f", "old\n")], &[]),
            (&[("f", "old\n")], &[1]),
            (&[("f", "same\n")], &[2]),
        ],
        // Here the replay stops.
        &[
            (&[("f", "mine\n")], &[]),
            (&[("f", "theirs\n")], &[]),
            (&[("f", "mine\n"), ("m", "m\n")], &[0]),
            (&[("f", "theirs\n"), ("t", "t\n")], &[1]),
        ],
    ];
    for commits in rows {
        for go in [pulled, squashed] {
            let sb = Sandbox::new();
            let (col, _) = clone_of(&sb, commits);
            let before = state(&sb, &col);
            assert_eq!(told(go(&sb, &col)), APART);
            assert_eq!(state(&sb, &col), before);
            assert!(clean(&sb, &col));
        }
    }
}

// Two histories made apart, as after a rewrite down to the first commit.
#[test]
fn the_way_out_without_a_shared_commit_works() {
    let sb = Sandbox::new();
    let col = unborn(&sb);
    write(&col, "m.txt", "mine\n");
    assert!(commit_all(&col, "m", &sb.options()).unwrap().is_some());
    sb.git(sb.path(), &["clone", "-q", "empty.git", "other"]);
    let other = sb.path().join("other");
    write(&other, "t.txt", "theirs\n");
    sb.commit_all(&other, "t");
    sb.git(&other, &["push", "-q", "origin", "HEAD:refs/heads/main"]);
    assert_eq!(told(pulled(&sb, &col)), APART);

    let (mine, copy) = (col.join("m.txt"), sb.path().join("m.txt"));
    fs::copy(&mine, &copy).unwrap();
    sb.git(&col, &["reset", "-q", "--hard", "@{u}"]);
    assert!(!mine.exists());
    fs::copy(&copy, &mine).unwrap();
    assert!(commit_all(&col, "m", &sb.options()).unwrap().is_some());
    assert_eq!(pulled(&sb, &col).unwrap(), RebasePulled::UpToDate);
    push(&col, None, &CancelFlag::new(), &sb.options()).unwrap();
    assert_eq!(rev(&sb, &col, "HEAD^"), rev(&sb, &other, "HEAD"));
    holds(&sb, &col, &[("m.txt", "mine\n"), ("t.txt", "theirs\n")]);
}

/// `rel` is executable in the commit at HEAD.
#[cfg(unix)]
fn runs(sb: &Sandbox, col: &Path, rel: &str) -> bool {
    sb.git(col, &["ls-tree", "HEAD", rel])
        .starts_with("100755 ")
}

#[cfg(unix)]
fn make_run(at: &Path) {
    use std::os::unix::fs::PermissionsExt as _;
    fs::set_permissions(at, fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(unix)]
#[test]
fn a_mode_that_one_side_set_is_kept_when_both_made_the_same_edit() {
    for by_me in [true, false] {
        let sb = Sandbox::new();
        let base = [("c", Some("base\n")), ("run.sh", Some("old\n"))];
        let col = base_with(&sb, &base);
        if by_me {
            make_run(&col.join("run.sh"));
        }
        let mine = [("c", Some("mine\n")), ("run.sh", Some("new\n"))];
        commit_mine(&sb, &col, &mine);
        on_main(&sb, |seed| {
            write(seed, "c", "theirs\n");
            write(seed, "run.sh", "new\n");
            if !by_me {
                make_run(&seed.join("run.sh"));
            }
            sb.git(seed, &["add", "-A"]);
        });
        let got = pulled(&sb, &col).unwrap();
        let RebasePulled::Conflicted { paths, .. } = &got else {
            panic!("expected a conflict, got {got:?}");
        };
        assert_eq!(kinds(paths), [("c", ConflictKind::BothChanged)]);
        assert!(runs(&sb, &col, "run.sh"), "set by me: {by_me}");
        assert!(clean(&sb, &col));
    }
}

/// The pull ends with `files`, sent as `unpushed` commits on top of `tip`, and no clash.
fn goes_through(sb: &Sandbox, col: &Path, tip: &str, unpushed: usize, files: Files<'_>) {
    let local = rev(sb, col, "HEAD");
    let got = pulled(sb, col).unwrap();
    let to = rev(sb, col, "HEAD");
    assert_eq!(got, RebasePulled::Rebased { to, unpushed });
    assert_eq!(rev(sb, col, &format!("HEAD~{unpushed}")), tip);
    assert_eq!(rev(sb, col, "refs/apinata/pre-sync"), local);
    assert!(nothing_kept(sb));
    holds(sb, col, files);
}

/// The subjects of what I would push, the newest first.
fn subjects(sb: &Sandbox, col: &Path) -> String {
    sb.git(col, &["log", "--format=%s", "origin/main..HEAD"])
}

const ONE: &str = "Keep local changes in one commit\n";

#[test]
fn a_replay_that_stops_on_the_way_to_a_clean_result_goes_through() {
    let sb = Sandbox::new();
    let commits: [Made<'_>; 4] = [
        (&[("f", "a\n")], &[]),
        (&[("f", "mine\n")], &[0]),
        (&[("f", "a\n"), ("m", "m\n")], &[1]),
        (&[("f", "theirs\n")], &[0]),
    ];
    let (col, tip) = clone_of(&sb, &commits);
    goes_through(&sb, &col, &tip, 1, &[("f", "theirs\n"), ("m", "m\n")]);
    assert_eq!(subjects(&sb, &col), ONE);
}

#[test]
fn a_file_that_one_side_renamed_and_the_other_deleted_stays() {
    let base: Files<'_> = &[("f", LONG), ("k", "k\n")];
    let renamed: Files<'_> = &[("g", LONG), ("k", "k\n"), ("m", "m\n")];
    let mine: [Made<'_>; 3] = [(base, &[]), (renamed, &[0]), (&[("k", "k\n")], &[0])];
    let theirs: [Made<'_>; 3] = [
        (base, &[]),
        (&[("k", "k\n"), ("m", "m\n")], &[0]),
        (&[("g", LONG), ("k", "k\n")], &[0]),
    ];
    for commits in [mine, theirs] {
        let sb = Sandbox::new();
        let (col, tip) = clone_of(&sb, &commits);
        goes_through(&sb, &col, &tip, 1, renamed);
        assert_eq!(subjects(&sb, &col), ONE);
    }
}

#[test]
fn a_file_i_renamed_stays_beside_a_clash() {
    let sb = Sandbox::new();
    let commits: [Made<'_>; 3] = [
        (&[("f", LONG), ("k", "k\n")], &[]),
        (&[("g", LONG), ("k", "mine\n")], &[0]),
        (&[("k", "theirs\n")], &[0]),
    ];
    let (col, tip) = clone_of(&sb, &commits);
    let shown = [("k", ConflictKind::BothChanged)];
    let want = [("g", LONG), ("k", "theirs\n")];
    clashes(&sb, &col, &tip, &shown, &want);
}

#[test]
fn a_file_that_the_team_added_and_removed_is_still_mine_to_add() {
    let sb = Sandbox::new();
    let commits: [Made<'_>; 5] = [
        (&[("k", "k\n")], &[]),
        (&[("k", "k\n"), ("z", "z\n")], &[0]),
        (&[("k", "k\n")], &[1]),
        (&[("k", "k\n"), ("z", "z\n")], &[0]),
        (&[("k", "k\n"), ("q", "q\n")], &[2]),
    ];
    let (col, tip) = clone_of(&sb, &commits);
    let want = [("k", "k\n"), ("q", "q\n"), ("z", "z\n")];
    goes_through(&sb, &col, &tip, 1, &want);
    assert_eq!(subjects(&sb, &col), ONE);
}

#[test]
fn a_file_that_two_of_my_commits_add_stays_when_the_team_removed_it() {
    let sb = Sandbox::new();
    let commits: [Made<'_>; 5] = [
        (&[("k", "k\n")], &[]),
        (&[("k", "k\n"), ("w", "w\n"), ("z", "z\n")], &[0]),
        (&[("k", "k\n"), ("z", "z\n")], &[0]),
        (&[("k", "k\n"), ("z", "z\n")], &[1]),
        (&[("k", "k\n")], &[2]),
    ];
    let (col, tip) = clone_of(&sb, &commits);
    goes_through(&sb, &col, &tip, 2, &[("k", "k\n"), ("z", "z\n")]);
    assert_eq!(subjects(&sb, &col), "c3\nc1\n");
}

#[test]
fn what_the_team_took_back_stays_away_with_two_bases() {
    let mine: Files<'_> = &[("k", "k\n"), ("m", "m\n"), ("x", "x\n"), ("y", "y\n")];
    let rows: [(Files<'_>, Files<'_>); 2] = [
        (
            &[("k", "k\n"), ("x", "x\n")],
            &[("k", "k\n"), ("m", "m\n"), ("x", "x\n")],
        ),
        (
            &[("k", "k\n"), ("y", "y\n")],
            &[("k", "k\n"), ("m", "m\n"), ("y", "y\n")],
        ),
    ];
    for (team, want) in rows {
        let sb = Sandbox::new();
        let (col, tip) = clone_of(&sb, &both_merged(mine, team));
        goes_through(&sb, &col, &tip, 1, want);
    }
}

/// `first`, eight lines that nobody touches, and `last`.
fn lines(first: &str, last: &str) -> String {
    format!("{first}\n{LONG}{last}\n")
}

#[test]
fn an_undone_line_beside_my_edit_in_one_file_stays_theirs() {
    let sb = Sandbox::new();
    let [base, same, mine] = [("a", "b"), ("same", "b"), ("a", "mine")].map(|(f, l)| lines(f, l));
    let commits: [Made<'_>; 4] = [
        (&[("f", &base)], &[]),
        (&[("f", &same)], &[0]),
        (&[("f", &mine)], &[1]),
        (&[("f", &same)], &[0]),
    ];
    let (col, tip) = clone_of(&sb, &commits);
    goes_through(&sb, &col, &tip, 1, &[("f", &lines("same", "mine"))]);
    assert_eq!(subjects(&sb, &col), ONE);
}

#[test]
fn an_undone_line_next_to_my_edit_is_a_clash() {
    let sb = Sandbox::new();
    let commits: [Made<'_>; 4] = [
        (&[("f", "a\nb\n")], &[]),
        (&[("f", "same\nb\n")], &[0]),
        (&[("f", "a\nmine\n")], &[1]),
        (&[("f", "same\nb\n")], &[0]),
    ];
    let (col, tip) = clone_of(&sb, &commits);
    let shown = [("f", ConflictKind::BothChanged)];
    clashes(&sb, &col, &tip, &shown, &[("f", "same\nb\n")]);
    assert_eq!(text(&sb.path().join("copies"), "f"), "a\nmine\n");
}

#[test]
fn an_undone_change_stays_theirs_when_another_file_clashes() {
    let sb = Sandbox::new();
    let commits: [Made<'_>; 4] = [
        (&[("f", "a\n"), ("g", "a\nb\n")], &[]),
        (&[("f", "same\n"), ("g", "same\nb\n")], &[0]),
        (&[("f", "a\n"), ("g", "same\nmine\n")], &[1]),
        (&[("f", "same\n"), ("g", "same\nb\n")], &[0]),
    ];
    let (col, tip) = clone_of(&sb, &commits);
    let shown = [("g", ConflictKind::BothChanged)];
    let want = [("f", "same\n"), ("g", "same\nb\n")];
    clashes(&sb, &col, &tip, &shown, &want);
}

#[test]
fn my_edit_on_top_of_an_identical_one_is_a_clash_with_a_copy() {
    let sb = Sandbox::new();
    let commits: [Made<'_>; 4] = [
        (&[("f", "a\n")], &[]),
        (&[("f", "same\n")], &[0]),
        (&[("f", "mine\n")], &[1]),
        (&[("f", "same\n")], &[0]),
    ];
    let (col, tip) = clone_of(&sb, &commits);
    let shown = [("f", ConflictKind::BothChanged)];
    clashes(&sb, &col, &tip, &shown, &[("f", "same\n")]);
    assert_eq!(text(&sb.path().join("copies"), "f"), "mine\n");
}

#[test]
fn a_file_i_renamed_after_the_team_added_the_same_stays_theirs() {
    let sb = Sandbox::new();
    let commits: [Made<'_>; 4] = [
        (&[("k", "k\n")], &[]),
        (&[("k", "k\n"), ("new", "n\n")], &[0]),
        (&[("k", "k\n"), ("users", "n\n")], &[1]),
        (&[("k", "k\n"), ("new", "n\n")], &[0]),
    ];
    let (col, tip) = clone_of(&sb, &commits);
    let want = [("k", "k\n"), ("new", "n\n"), ("users", "n\n")];
    goes_through(&sb, &col, &tip, 1, &want);
}

#[test]
fn my_commits_that_come_to_nothing_push_nothing() {
    // They cancel out, or the team has all that is left of them.
    let rows: [[Made<'_>; 4]; 2] = [
        [
            (&[("k", "k\n")], &[]),
            (&[("k", "k\n"), ("new", "n\n")], &[0]),
            (&[("k", "k\n")], &[1]),
            (&[("k", "k\n"), ("new", "n\n")], &[0]),
        ],
        [
            (&[("f", "a\n"), ("g", "a\n")], &[]),
            (&[("f", "same\n"), ("g", "same\n")], &[0]),
            (&[("f", "same\n"), ("g", "a\n")], &[1]),
            (&[("f", "same\n"), ("g", "same\n")], &[0]),
        ],
    ];
    for commits in rows {
        let sb = Sandbox::new();
        let (col, tip) = clone_of(&sb, &commits);
        goes_through(&sb, &col, &tip, 0, commits[3].0);
    }
}

#[test]
fn a_change_made_in_a_merge_commit_is_kept() {
    // The merge is my only unpushed commit, since the team has what I merged.
    let sb = Sandbox::new();
    let commits: [Made<'_>; 4] = [
        (&[("a", "a\n")], &[]),
        (&[("a", "a\n"), ("s", "s\n")], &[0]),
        (
            &[("a", "in the merge\n"), ("e", "e\n"), ("s", "s\n")],
            &[0, 1],
        ),
        (&[("a", "a\n"), ("s", "s\n"), ("t", "t\n")], &[1]),
    ];
    let (col, tip) = clone_of(&sb, &commits);
    let want = [
        ("a", "in the merge\n"),
        ("e", "e\n"),
        ("s", "s\n"),
        ("t", "t\n"),
    ];
    goes_through(&sb, &col, &tip, 1, &want);

    // Beside ordinary commits of mine.
    let sb = Sandbox::new();
    let commits: [Made<'_>; 5] = [
        (&[("a", "a\n")], &[]),
        (&[("a", "a\n"), ("c", "c\n")], &[0]),
        (&[("a", "a\n"), ("s", "s\n")], &[0]),
        (
            &[("a", "in the merge\n"), ("c", "c\n"), ("s", "s\n")],
            &[1, 2],
        ),
        (&[("a", "a\n"), ("t", "t\n")], &[0]),
    ];
    let (col, tip) = clone_of(&sb, &commits);
    let want = [
        ("a", "in the merge\n"),
        ("c", "c\n"),
        ("s", "s\n"),
        ("t", "t\n"),
    ];
    goes_through(&sb, &col, &tip, 1, &want);
}

// The team's commit that deleted `f` and mine that edited it are both bases, and I put the old
// text back. Git's merge takes the edit without a word.
#[test]
fn bases_that_clash_with_each_other_are_no_clean_merge() {
    let sb = Sandbox::new();
    let commits: [Made<'_>; 7] = [
        (&[("f", "old\n"), ("k", "k\n")], &[]),
        (&[("k", "k\n")], &[0]),
        (&[("f", "edit\n"), ("k", "k\n")], &[0]),
        (&[("f", "old\n"), ("k", "k\n")], &[1, 2]),
        (&[("f", "edit\n"), ("k", "k\n")], &[1, 2]),
        (&[("f", "old\n"), ("k", "k\n"), ("m", "m\n")], &[3]),
        (&[("f", "edit\n"), ("k", "k\n"), ("t", "t\n")], &[4]),
    ];
    let (col, tip) = clone_of(&sb, &commits);
    let shown = [("f", ConflictKind::BothChanged)];
    let want = [("f", "edit\n"), ("k", "k\n"), ("m", "m\n"), ("t", "t\n")];
    clashes(&sb, &col, &tip, &shown, &want);
    assert_eq!(text(&sb.path().join("copies"), "f"), "old\n");
}

#[test]
fn more_than_two_bases_take_the_fallback() {
    let sb = Sandbox::new();
    let all: Files<'_> = &[("x", "x\n"), ("y", "y\n"), ("z", "z\n")];
    let commits: [Made<'_>; 8] = [
        (&[], &[]),
        (&[("x", "x\n")], &[0]),
        (&[("y", "y\n")], &[0]),
        (&[("z", "z\n")], &[0]),
        (all, &[1, 2, 3]),
        (all, &[3, 2, 1]),
        (
            &[("m", "m\n"), ("x", "x\n"), ("y", "y\n"), ("z", "z\n")],
            &[4],
        ),
        (
            &[("t", "t\n"), ("x", "x\n"), ("y", "y\n"), ("z", "z\n")],
            &[5],
        ),
    ];
    let (col, tip) = clone_of(&sb, &commits);
    let want = [
        ("m", "m\n"),
        ("t", "t\n"),
        ("x", "x\n"),
        ("y", "y\n"),
        ("z", "z\n"),
    ];
    clashes(&sb, &col, &tip, &[], &want);
}

#[test]
fn a_file_i_made_a_folder_after_the_same_commit_is_refused() {
    // What both sides add, what I make of it, and my file once `a` is `b`.
    let rows: [(&str, Files<'_>, &str); 2] = [
        ("a", &[("a/x", "mine\n"), ("k", "k\n")], "b/x"),
        ("a/x", &[("a", "mine\n"), ("k", "k\n")], "b"),
    ];
    for (both, then, moved) in rows {
        let sb = Sandbox::new();
        let same = [(both, "same\n"), ("k", "k\n")];
        let commits: [Made<'_>; 4] = [
            (&[("k", "k\n")], &[]),
            (&same, &[0]),
            (then, &[1]),
            (&same, &[0]),
        ];
        let (col, tip) = clone_of(&sb, &commits);
        let before = (rev(&sb, &col, "HEAD"), snapshot(&col));
        assert_eq!(told(pulled(&sb, &col)), rename_mine("a"));
        assert_eq!((rev(&sb, &col, "HEAD"), snapshot(&col)), before);
        assert!(nothing_kept(&sb));

        fs::rename(col.join("a"), col.join("b")).unwrap();
        assert!(commit_all(&col, "m", &sb.options()).unwrap().is_some());
        let want = [(both, "same\n"), (moved, "mine\n"), ("k", "k\n")];
        goes_through(&sb, &col, &tip, 1, &want);
    }
}

// Git's other way to rebase drops their mode, and the merge puts it right.
#[cfg(unix)]
#[test]
fn my_rename_keeps_their_mode() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[("run.sh", Some(LONG))]);
    sb.git(&col, &["config", "rebase.backend", "apply"]);
    commit_mine(&sb, &col, &[("run.sh", None), ("go.sh", Some(LONG))]);
    on_main(&sb, |seed| {
        sb.git(seed, &["update-index", "--chmod=+x", "run.sh"]);
    });
    let got = pulled(&sb, &col).unwrap();
    assert!(
        matches!(got, RebasePulled::Rebased { unpushed: 1, .. }),
        "{got:?}"
    );
    assert_eq!(sent(&sb, &col), "A\tgo.sh\nD\trun.sh\n");
    assert!(runs(&sb, &col, "go.sh") && clean(&sb, &col));
}

// Git takes `b.yml` for the renamed `a.yml`, since most of their lines are the same.
#[test]
fn my_new_file_beside_a_deleted_one_stays() {
    let sb = Sandbox::new();
    let new = format!("{LONG}mine\n");
    let commits: [Made<'_>; 4] = [
        (&[("a.yml", LONG), ("k", "k\n")], &[]),
        (&[("a.yml", LONG), ("b.yml", &new), ("k", "k\n")], &[0]),
        (&[("b.yml", &new), ("k", "k\n")], &[1]),
        (&[("k", "k\n")], &[0]),
    ];
    let (col, tip) = clone_of(&sb, &commits);
    goes_through(&sb, &col, &tip, 1, &[("b.yml", &new), ("k", "k\n")]);
    assert_eq!(subjects(&sb, &col), "c1\n");
}

// The driver runs for the merge only: each of my commits applies without one.
#[test]
fn a_merge_driver_that_dies_ends_in_a_clash() {
    let sb = Sandbox::new();
    let rule = "f merge=dies\n";
    let commits: [Made<'_>; 4] = [
        (&[(".gitattributes", rule), ("f", "a\n")], &[]),
        (&[(".gitattributes", rule), ("f", "same\n")], &[0]),
        (&[(".gitattributes", rule), ("f", "same\nmore\n")], &[1]),
        (&[(".gitattributes", rule), ("f", "same\n")], &[0]),
    ];
    let (col, tip) = clone_of(&sb, &commits);
    sb.git(&col, &["config", "merge.dies.driver", "exit 129"]);
    let shown = [("f", ConflictKind::BothChanged)];
    let want = [(".gitattributes", rule), ("f", "same\n")];
    clashes(&sb, &col, &tip, &shown, &want);
    assert_eq!(text(&sb.path().join("copies"), "f"), "same\nmore\n");
}

#[test]
fn commits_that_replay_to_the_same_result_stay_as_they_are() {
    let sb = Sandbox::new();
    let commits: [Made<'_>; 4] = [
        (&[("f", LONG), ("k", "k\n")], &[]),
        (&[("g", LONG), ("k", "k\n")], &[0]),
        (&[("g", LONG), ("k", "mine\n")], &[1]),
        (&[("f", LONG), ("k", "k\n"), ("t", "t\n")], &[0]),
    ];
    let (col, tip) = clone_of(&sb, &commits);
    let want = [("g", LONG), ("k", "mine\n"), ("t", "t\n")];
    goes_through(&sb, &col, &tip, 2, &want);
    assert_eq!(subjects(&sb, &col), "c2\nc1\n");
}

// Git's merge stops on a submodule that both sides moved, also when the lists hide it. Theirs
// stays, and what else I did still goes through.
#[test]
fn a_hidden_submodule_that_both_moved_stops_no_other_change() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[]);
    let rules = "[submodule \"a\"]\n\tpath = a\n\turl = ./a\n\tignore = all\n";
    on_main(&sb, |seed| {
        write(seed, ".gitmodules", rules);
        sb.git(seed, &["add", ".gitmodules"]);
        put_submodule(&sb, seed, "1");
    });
    sb.git(&col, &["pull", "-q", "--ff-only"]);
    // Alone in its commit, a rebase drops my move and goes on.
    put_submodule(&sb, &col, "3");
    sb.git(&col, &["commit", "-q", "-m", "moved"]);
    write(&col, "m.txt", "mine\n");
    sb.git(&col, &["add", "m.txt"]);
    sb.git(&col, &["commit", "-q", "-m", "mine"]);
    let tip = on_main(&sb, |seed| put_submodule(&sb, seed, "2"));
    let got = pulled(&sb, &col).unwrap();
    let to = rev(&sb, &col, "HEAD");
    let paths = Vec::new();
    assert_eq!(got, RebasePulled::Conflicted { to, paths });
    assert_eq!(rev(&sb, &col, "HEAD^"), tip);
    assert_eq!(rev(&sb, &col, "HEAD:a"), "2".repeat(40));
    assert_eq!(text(&col, "m.txt"), "mine\n");
    assert!(clean(&sb, &col));
}

/// What the team takes out of its history.
const TOKEN: &str = "token: sk-live-7f3a\n";

/// The message of a commit that the fallback makes.
const KEPT_AFTER: &str = "Keep local changes after a sync conflict\n";

type Go = fn(&Sandbox, &Path) -> Result<RebasePulled, SyncError>;

/// Like [`clone_of`], but the team was at the second of `commits` when it was last fetched. It went
/// over to the last one since, which the clone doesn't know yet.
fn replaced(sb: &Sandbox, commits: &[Made<'_>]) -> PathBuf {
    let (col, tip) = clone_of(sb, commits);
    let old = format!("HEAD~{}:refs/heads/main", commits.len() - 3);
    sb.git(&col, &["push", "-q", "-f", "origin", &old]);
    let origin = sb.path().join("origin.git");
    sb.git(&origin, &["update-ref", "refs/heads/main", &tip]);
    col
}

/// `go` follows the new history with exactly these `clashes`, `made` as the messages of what I
/// would push, the newest first, and `files`. The push then sends no secret.
fn follows(
    go: Go,
    sb: &Sandbox,
    col: &Path,
    clashes: &[(&str, ConflictKind)],
    made: &str,
    files: Files<'_>,
) {
    let got = go(sb, col).unwrap();
    let RebasePulled::Rewritten { to, conflicts, .. } = &got else {
        panic!("expected Rewritten, got {got:?}");
    };
    assert_eq!(*to, rev(sb, col, "HEAD"));
    assert_eq!(kinds(conflicts), clashes);
    holds(sb, col, files);
    let messages = subjects(sb, col);
    send(sb, col).unwrap();
    let all = on_server(sb);
    assert!(!all.contains(SECRET), "{all}");
    assert_eq!(messages, made);
}

/// The team and I add the same file, and I rename mine.
const RENAMED: [Made<'static>; 5] = [
    (&[("k", "k\n")], &[]),
    (&[("k", "k\n"), ("s.yml", TOKEN)], &[0]),
    (&[("k", "k\n"), ("new", "n\n"), ("s.yml", TOKEN)], &[1]),
    (&[("k", "k\n"), ("s.yml", TOKEN), ("users", "n\n")], &[2]),
    (&[("k", "k\n"), ("new", "n\n")], &[0]),
];

const RENAMED_ENDS: Files<'static> = &[("k", "k\n"), ("new", "n\n"), ("users", "n\n")];

#[test]
fn after_a_replaced_history_their_file_stays_beside_my_renamed_one() {
    let sb = Sandbox::new();
    let col = replaced(&sb, &RENAMED);
    follows(pulled, &sb, &col, &[], KEPT_AFTER, RENAMED_ENDS);
}

#[test]
fn after_a_replaced_history_an_undone_change_stays_theirs() {
    let sb = Sandbox::new();
    let commits: [Made<'_>; 5] = [
        (&[("f", "a\n")], &[]),
        (&[("f", "a\n"), ("s.yml", TOKEN)], &[0]),
        (&[("f", "same\n"), ("s.yml", TOKEN)], &[1]),
        (&[("f", "a\n"), ("m", "m\n"), ("s.yml", TOKEN)], &[2]),
        (&[("f", "same\n")], &[0]),
    ];
    let col = replaced(&sb, &commits);
    let want = [("f", "same\n"), ("m", "m\n")];
    follows(pulled, &sb, &col, &[], KEPT_AFTER, &want);
}

#[test]
fn a_purged_file_i_deleted_and_put_back_stays_gone() {
    let sb = Sandbox::new();
    let commits: [Made<'_>; 5] = [
        (&[("k", "k\n")], &[]),
        (&[("k", "k\n"), ("s.yml", TOKEN)], &[0]),
        (&[("k", "k\n")], &[1]),
        (&[("k", "k\n"), ("m", "m\n"), ("s.yml", TOKEN)], &[2]),
        (&[("k", "k\n")], &[0]),
    ];
    let col = replaced(&sb, &commits);
    let want = [("k", "k\n"), ("m", "m\n")];
    follows(pulled, &sb, &col, &[], KEPT_AFTER, &want);
}

#[test]
fn a_purged_file_between_my_commits_is_not_sent() {
    let sb = Sandbox::new();
    let commits: [Made<'_>; 6] = [
        (&[("k", "k\n")], &[]),
        (&[("k", "k\n"), ("s.yml", TOKEN)], &[0]),
        (&[("k", "k\n")], &[1]),
        (&[("k", "k\n"), ("s.yml", TOKEN)], &[2]),
        (&[("k", "k\n"), ("m", "m\n")], &[3]),
        (&[("k", "k\n")], &[0]),
    ];
    let col = replaced(&sb, &commits);
    follows(pulled, &sb, &col, &[], ONE, &[("k", "k\n"), ("m", "m\n")]);
}

#[test]
fn after_a_replaced_history_a_file_i_made_a_folder_is_refused() {
    // What both sides add, what I make of it, and my file once `a` is `b`.
    for (both, then, moved) in [("a", "a/x", "b/x"), ("a/x", "a", "b")] {
        let sb = Sandbox::new();
        let commits: [Made<'_>; 5] = [
            (&[("k", "k\n")], &[]),
            (&[("k", "k\n"), ("s.yml", TOKEN)], &[0]),
            (&[(both, "same\n"), ("k", "k\n"), ("s.yml", TOKEN)], &[1]),
            (&[(then, "mine\n"), ("k", "k\n"), ("s.yml", TOKEN)], &[2]),
            (&[(both, "same\n"), ("k", "k\n")], &[0]),
        ];
        let col = replaced(&sb, &commits);
        let before = state(&sb, &col);
        assert_eq!(told(pulled(&sb, &col)), rename_mine("a"));
        assert_eq!(state(&sb, &col), before);

        fs::rename(col.join("a"), col.join("b")).unwrap();
        assert!(commit_all(&col, "m", &sb.options()).unwrap().is_some());
        let want = [(both, "same\n"), (moved, "mine\n"), ("k", "k\n")];
        follows(pulled, &sb, &col, &[], KEPT_AFTER, &want);
    }
}

// The replay takes the purged line out of my renamed file, but it also undoes their `k`. The
// fallback that puts `k` right must not bring the line back.
#[test]
fn a_purged_line_stays_out_of_my_renamed_file_beside_a_clash() {
    let sb = Sandbox::new();
    let old = format!("{LONG}{TOKEN}");
    let commits: [Made<'_>; 6] = [
        (&[("f", LONG), ("k", "k\n")], &[]),
        (&[("f", &old), ("k", "k\n")], &[0]),
        (&[("f", &old), ("k", "same\n")], &[1]),
        (&[("f", &old), ("k", "mine\n")], &[2]),
        (&[("k", "mine\n"), ("r", &old)], &[3]),
        (&[("f", LONG), ("k", "same\n")], &[0]),
    ];
    let col = replaced(&sb, &commits);
    let shown = [
        ("f", ConflictKind::DeletedLocally),
        ("k", ConflictKind::BothChanged),
        ("r", ConflictKind::DeletedRemotely),
    ];
    let want = [("f", LONG), ("k", "same\n")];
    follows(pulled, &sb, &col, &shown, "", &want);
    assert_eq!(text(&sb.path().join("copies"), "r"), old);
}

/// Two commits of mine that nothing of the team's touches.
const APART_FROM_THEIRS: [Made<'static>; 5] = [
    (&[("k", "k\n")], &[]),
    (&[("k", "k\n"), ("s.yml", TOKEN)], &[0]),
    (&[("k", "k\n"), ("m", "m\n"), ("s.yml", TOKEN)], &[1]),
    (
        &[("k", "k\n"), ("m", "m\n"), ("n", "n\n"), ("s.yml", TOKEN)],
        &[2],
    ),
    (&[("k", "k\n"), ("t", "t\n")], &[0]),
];

const ALL_OF_THEM: Files<'static> = &[("k", "k\n"), ("m", "m\n"), ("n", "n\n"), ("t", "t\n")];

#[test]
fn a_squash_after_a_replaced_history_keeps_its_message() {
    let sb = Sandbox::new();
    let col = replaced(&sb, &APART_FROM_THEIRS);
    follows(squashed, &sb, &col, &[], "m\n", ALL_OF_THEM);
}

/// The shared commit, the old one, one of mine and the team's.
const SINGLE: [Made<'static>; 4] = [
    APART_FROM_THEIRS[0],
    APART_FROM_THEIRS[1],
    APART_FROM_THEIRS[2],
    APART_FROM_THEIRS[4],
];

const SINGLE_ENDS: Files<'static> = &[("k", "k\n"), ("m", "m\n"), ("t", "t\n")];

#[test]
fn after_a_replaced_history_one_commit_of_mine_stays_as_it_is() {
    let sb = Sandbox::new();
    let col = replaced(&sb, &SINGLE);
    follows(pulled, &sb, &col, &[], "c2\n", SINGLE_ENDS);
}

#[cfg(unix)]
const SIGNED: &str = "printf '\\n[GNUPG:] SIG_CREATED x\\n' >&2\n\
     printf '%s\\n' '-----BEGIN PGP SIGNATURE-----' '' x '-----END PGP SIGNATURE-----'\n";

// Git signs the two commits it replays, and then the one is signed. The check asks for nothing.
#[cfg(unix)]
#[test]
fn after_a_replaced_history_several_commits_become_one_signed_one() {
    let sb = Sandbox::new();
    let col = replaced(&sb, &APART_FROM_THEIRS);
    let asked = sb.path().join("asked");
    let lines = format!("echo x >> '{}'\n{SIGNED}", asked.display());
    signs_with(&sb, &col, &lines);
    follows(pulled, &sb, &col, &[], ONE, ALL_OF_THEM);
    let made = sb.git(&col, &["cat-file", "commit", "HEAD"]);
    assert!(made.contains("\ngpgsig "), "{made}");
    assert_eq!(fs::read_to_string(asked).unwrap(), "x\nx\nx\n");
}

#[cfg(unix)]
#[test]
fn a_check_that_fails_takes_the_fallback() {
    let sb = Sandbox::new();
    let col = replaced(&sb, &SINGLE);
    let fail = "echo broken >&2; exit 128";
    let opts = crate::git_sync::wrapped(&sb, "failing", "merge", fail, "").0;
    let copies = sb.path().join("copies");
    let got = rebase_pull(&col, &copies, &CancelFlag::new(), &opts).unwrap();
    assert!(
        matches!(&got, RebasePulled::Rewritten { conflicts, .. } if conflicts.is_empty()),
        "{got:?}"
    );
    assert_eq!(subjects(&sb, &col), KEPT_AFTER);
    holds(&sb, &col, SINGLE_ENDS);
}

#[cfg(unix)]
#[test]
fn a_check_whose_folder_is_cleared_changes_nothing() {
    let sb = Sandbox::new();
    let col = replaced(&sb, &SINGLE);
    let before = state(&sb, &col);
    let clear = "rm -f .git; exit 1";
    let opts = crate::git_sync::wrapped(&sb, "clearing", "merge", clear, "").0;
    let copies = sb.path().join("copies");
    told(rebase_pull(&col, &copies, &CancelFlag::new(), &opts));
    assert_eq!(state(&sb, &col), before);
    follows(pulled, &sb, &col, &[], "c2\n", SINGLE_ENDS);
}

// What I added and removed again leaves nothing to send.
#[test]
fn after_a_replaced_history_commits_that_come_to_nothing_push_nothing() {
    let sb = Sandbox::new();
    let commits: [Made<'_>; 5] = [
        (&[("k", "k\n")], &[]),
        (&[("k", "k\n"), ("s.yml", TOKEN)], &[0]),
        (&[("k", "k\n"), ("m", "m\n"), ("s.yml", TOKEN)], &[1]),
        (&[("k", "k\n"), ("s.yml", TOKEN)], &[2]),
        (&[("k", "k\n"), ("t", "t\n")], &[0]),
    ];
    let col = replaced(&sb, &commits);
    follows(pulled, &sb, &col, &[], "", &[("k", "k\n"), ("t", "t\n")]);
}

#[test]
fn a_squash_with_two_bases_brings_nothing_back() {
    let mine: Files<'_> = &[("k", "k\n"), ("m", "m\n"), ("x", "x\n"), ("y", "y\n")];
    let rows: [(Files<'_>, Files<'_>); 2] = [
        (
            &[("k", "k\n"), ("x", "x\n")],
            &[("k", "k\n"), ("m", "m\n"), ("x", "x\n")],
        ),
        (
            &[("k", "k\n"), ("y", "y\n")],
            &[("k", "k\n"), ("m", "m\n"), ("y", "y\n")],
        ),
    ];
    for (team, want) in rows {
        let sb = Sandbox::new();
        let (col, tip) = clone_of(&sb, &both_merged(mine, team));
        let local = rev(&sb, &col, "HEAD");
        let got = squashed(&sb, &col).unwrap();
        let to = rev(&sb, &col, "HEAD");
        assert_eq!(got, RebasePulled::Rebased { to, unpushed: 1 });
        assert_eq!(rev(&sb, &col, "HEAD^"), tip);
        assert_eq!(rev(&sb, &col, "refs/apinata/pre-sync"), local);
        holds(&sb, &col, want);
    }
}

// A squash is there to leave a refused text out of what is pushed.
#[test]
fn a_squash_with_two_bases_pushes_no_older_text() {
    let merged = both_merged(
        &[("c", "s3cr3t\n"), ("k", "k\n"), ("x", "x\n"), ("y", "y\n")],
        &[("k", "k\n"), ("t", "t\n"), ("x", "x\n"), ("y", "y\n")],
    );
    let [a, b, c, d, e, with_secret, their_tip] = merged;
    let then: Files<'_> = &[("c", "fixed\n"), ("k", "k\n"), ("x", "x\n"), ("y", "y\n")];
    let two: &[Made<'_>] = &[
        a,
        b,
        c,
        d,
        e,
        with_secret,
        (then, &[5]),
        (their_tip.0, &[4]),
    ];
    let sb = Sandbox::new();
    let (col, tip) = clone_of(&sb, two);
    squashed(&sb, &col).unwrap();
    assert_eq!(rev(&sb, &col, "HEAD^"), tip);
    let log = sb.git(&col, &["log", "-p", "--format=%h", "origin/main..HEAD"]);
    assert!(log.contains("fixed") && !log.contains("s3cr3t"), "{log}");
    assert!(clean(&sb, &col));
}

/// From `base` I made the commits `mine` and the team `team`. A pull shows exactly the clashes
/// `shown`, each with a copy of my file, and ends with `files`. So does one after the team took a
/// secret out of its history.
fn both_ways(
    base: Files<'_>,
    mine: &[Files<'_>],
    team: Files<'_>,
    shown: &[(&str, ConflictKind)],
    files: Files<'_>,
) {
    for replaces in [false, true] {
        let secret: Files<'_> = if replaces { &[("s.yml", TOKEN)] } else { &[] };
        let mut all = vec![base.to_vec()];
        if replaces {
            all.push([base, secret].concat());
        }
        all.extend(mine.iter().map(|files| [*files, secret].concat()));
        let parents: Vec<_> = (0..all.len()).collect();
        let mut commits: Vec<Made<'_>> = vec![(&all[0], &[])];
        for (files, parent) in all[1..].iter().zip(&parents) {
            commits.push((files, std::slice::from_ref(parent)));
        }
        commits.push((team, &[0]));

        let sb = Sandbox::new();
        let col = match replaces {
            true => replaced(&sb, &commits),
            false => clone_of(&sb, &commits).0,
        };
        let got = pulled(&sb, &col).unwrap();
        let paths: &[_] = match &got {
            RebasePulled::Rebased { .. } if !replaces => &[],
            RebasePulled::Conflicted { paths, .. } if !replaces => paths,
            RebasePulled::Rewritten { conflicts, .. } if replaces => conflicts,
            _ => panic!("unexpected {got:?}"),
        };
        assert_eq!(kinds(paths), shown, "replaced: {replaces}");
        let want: String = (files.iter())
            .map(|file| stored(&sb, &col, file))
            .map(|(mode, id, name)| format!("{mode} {id} 0\t{name}\n"))
            .collect();
        assert_eq!(sb.git(&col, &["ls-files", "-s"]), want);
        assert!(clean(&sb, &col));
        let last = mine[mine.len() - 1];
        for (name, kind) in shown {
            let copy = sb.path().join("copies").join(name);
            if *kind == ConflictKind::DeletedLocally {
                assert!(!copy.exists());
                continue;
            }
            let my = last.iter().find(|file| file.0 == *name).unwrap();
            assert_eq!(fs::read_to_string(copy).unwrap(), my.1);
        }
        send(&sb, &col).unwrap();
        assert!(!on_server(&sb).contains(SECRET));
    }
}

const BOTH: ConflictKind = ConflictKind::BothChanged;
const TEAM_DELETED: ConflictKind = ConflictKind::DeletedRemotely;
const I_DELETED: ConflictKind = ConflictKind::DeletedLocally;

/// [`LONG`] with my edit, with the team's and with both.
const EDIT: &str = "1\n2\n3\nmine\n5\n6\n7\n8\n";
const THEIRS: &str = "1\n2\n3\n4\n5\n6\n7\ntheirs\n";
const JOINT: &str = "1\n2\n3\nmine\n5\n6\n7\ntheirs\n";
const OTHER: &str = "new\nother\n";

// Git takes my new file for an edit of the file that both moved, and writes it over theirs.
#[test]
fn a_file_both_moved_stays_when_i_reuse_its_old_name() {
    let base: Files<'_> = &[("g", LONG), ("k", "k\n")];
    let moved: Files<'_> = &[("d/z", LONG), ("k", "k\n")];
    let reused: Files<'_> = &[("d/z", LONG), ("g", OTHER), ("k", "k\n")];
    for mine in [&[reused][..], &[moved, reused]] {
        both_ways(base, mine, moved, &[("g", TEAM_DELETED)], moved);
    }
    // The same when I copied the file and edited the first one.
    let copied: Files<'_> = &[("d/z", LONG), ("g", EDIT), ("k", "k\n")];
    both_ways(base, &[copied], moved, &[("g", TEAM_DELETED)], moved);
}

#[test]
fn a_new_file_of_theirs_stays_at_the_old_name_of_a_file_both_moved() {
    let base: Files<'_> = &[("g", LONG), ("k", "k\n")];
    let moved: Files<'_> = &[("d/z", LONG), ("k", "k\n")];
    let rows: [Files<'_>; 3] = [
        &[("d/z", LONG), ("g", OTHER), ("k", "k\n")],
        // An edit of the old file beside a copy of it at my new name.
        &[("d/z", LONG), ("g", THEIRS), ("k", "k\n")],
        &[("d/z", LONG), ("100755:g", LONG), ("k", "k\n")],
    ];
    for team in rows {
        both_ways(base, &[moved], team, &[("g", I_DELETED)], team);
    }
}

#[test]
fn a_folder_both_moved_stays_when_one_old_name_is_reused() {
    let base: Files<'_> = &[("a/1", LONG), ("a/2", "q\nw\ne\n"), ("k", "k\n")];
    let moved: Files<'_> = &[("b/1", LONG), ("b/2", "q\nw\ne\n"), ("k", "k\n")];
    let reused: Files<'_> = &[
        ("a/1", OTHER),
        ("b/1", LONG),
        ("b/2", "q\nw\ne\n"),
        ("k", "k\n"),
    ];
    both_ways(base, &[reused], moved, &[("a/1", TEAM_DELETED)], moved);
    both_ways(base, &[moved], reused, &[("a/1", I_DELETED)], reused);
}

#[test]
fn a_rename_on_one_side_still_takes_the_other_sides_change() {
    let base: Files<'_> = &[("g", LONG), ("k", "k\n")];
    let moved: Files<'_> = &[("d/z", LONG), ("k", "k\n")];
    let my_edit: Files<'_> = &[("d/z", EDIT), ("k", "k\n")];
    let edited: Files<'_> = &[("g", THEIRS), ("k", "k\n")];
    let runs: Files<'_> = &[("100755:g", LONG), ("k", "k\n")];
    let after: Files<'_> = &[("d/z", THEIRS), ("k", "k\n")];
    let runs_after: Files<'_> = &[("100755:d/z", LONG), ("k", "k\n")];
    let joint: Files<'_> = &[("d/z", JOINT), ("k", "k\n")];
    for (mine, team, want) in [
        (moved, edited, after),
        (edited, moved, after),
        // I made their edit in the renamed file too.
        (after, edited, after),
        (moved, runs, runs_after),
        (runs, moved, runs_after),
        (my_edit, after, joint),
        (my_edit, edited, joint),
    ] {
        both_ways(base, &[mine], team, &[], want);
    }
    both_ways(
        &[("160000:a", "1"), ("k", "k\n")],
        &[&[("160000:b", "1"), ("k", "k\n")]],
        &[("160000:a", "2"), ("k", "k\n")],
        &[],
        &[("160000:b", "2"), ("k", "k\n")],
    );
}

#[test]
fn my_edit_goes_along_with_a_folder_the_team_moved() {
    let short = "q\nw\ne\n";
    both_ways(
        &[("a/1", LONG), ("a/2", short), ("k", "k\n")],
        &[&[("a/1", EDIT), ("a/2", short), ("k", "k\n")]],
        &[("b/1", LONG), ("b/2", short), ("k", "k\n")],
        &[],
        &[("b/1", EDIT), ("b/2", short), ("k", "k\n")],
    );
}

// The two merge bases have two of their own, and git's merge of those takes the edit for the text
// that both sides started from.
#[test]
fn bases_with_two_bases_of_their_own_are_no_clean_merge() {
    let sb = Sandbox::new();
    let old: Files<'_> = &[("f", "old\n"), ("k", "k\n")];
    let edit: Files<'_> = &[("f", "edit\n"), ("k", "k\n")];
    let commits: [Made<'_>; 7] = [
        (old, &[]),
        (&[("k", "k\n")], &[0]),
        (edit, &[0]),
        (old, &[1, 2]),
        (edit, &[1, 2]),
        (&[("f", "old\n"), ("k", "k\n"), ("m", "m\n")], &[3, 4]),
        (&[("f", "edit\n"), ("k", "k\n"), ("t", "t\n")], &[4, 3]),
    ];
    let (col, tip) = clone_of(&sb, &commits);
    let want = [("f", "edit\n"), ("k", "k\n"), ("m", "m\n"), ("t", "t\n")];
    clashes(&sb, &col, &tip, &[("f", BOTH)], &want);
    assert_eq!(text(&sb.path().join("copies"), "f"), "old\n");
}

#[test]
fn bases_that_share_no_commit_take_the_fallback() {
    let sb = Sandbox::new();
    let commits: [Made<'_>; 4] = [
        (&[("k", "k\n")], &[]),
        (&[("k", "k\n"), ("x", "x\n")], &[]),
        (&[("k", "k\n"), ("m", "m\n"), ("x", "x\n")], &[0, 1]),
        (&[("k", "k\n"), ("t", "t\n"), ("x", "x\n")], &[1, 0]),
    ];
    let (col, tip) = clone_of(&sb, &commits);
    let want = [("k", "k\n"), ("m", "m\n"), ("t", "t\n"), ("x", "x\n")];
    clashes(&sb, &col, &tip, &[], &want);
}

#[test]
fn the_old_file_stays_when_the_new_name_i_gave_it_clashes() {
    let base: Files<'_> = &[("g", LONG), ("k", "k\n"), ("x", "x\n")];
    let team: Files<'_> = &[("d/z", OTHER), ("g", LONG), ("k", "k\n"), ("x", "x\n")];
    let shown = [("d/z", BOTH), ("g", I_DELETED)];
    for text in [LONG, EDIT] {
        let mine: Files<'_> = &[("d/z", text), ("k", "k\n"), ("x", "x\n")];
        both_ways(base, &[mine], team, &shown, team);
    }
    // A file that I only deleted goes all the same.
    let mine: Files<'_> = &[("d/z", LONG), ("k", "k\n")];
    let want: Files<'_> = &[("d/z", OTHER), ("g", LONG), ("k", "k\n")];
    both_ways(base, &[mine], team, &shown, want);
}

#[test]
fn of_a_folder_i_moved_only_the_file_whose_new_name_clashes_stays() {
    let short = "q\nw\ne\n";
    both_ways(
        &[("a/1", LONG), ("a/2", short), ("k", "k\n")],
        &[&[("b/1", LONG), ("b/2", short), ("k", "k\n")]],
        &[("a/1", LONG), ("a/2", short), ("b/1", OTHER), ("k", "k\n")],
        &[("a/1", I_DELETED), ("b/1", BOTH)],
        &[("a/1", LONG), ("b/1", OTHER), ("b/2", short), ("k", "k\n")],
    );
}

#[test]
fn the_old_file_stays_with_two_bases() {
    let sb = Sandbox::new();
    let mine: Files<'_> = &[("x", "x\n"), ("y", "y\n"), ("z", "k\n")];
    let team: Files<'_> = &[("k", "k\n"), ("x", "x\n"), ("y", "y\n"), ("z", OTHER)];
    let (col, tip) = clone_of(&sb, &both_merged(mine, team));
    clashes(&sb, &col, &tip, &[("k", I_DELETED), ("z", BOTH)], team);
}

// The old file can't stay beside a folder of its name.
#[test]
fn a_moved_file_whose_old_name_i_made_a_folder_is_refused_when_it_clashes() {
    let sb = Sandbox::new();
    let commits: [Made<'_>; 3] = [
        (&[("g", LONG), ("k", "k\n")], &[]),
        (&[("d/z", LONG), ("g/x", "x\n"), ("k", "k\n")], &[0]),
        (&[("d/z", OTHER), ("g", LONG), ("k", "k\n")], &[0]),
    ];
    let (col, _) = clone_of(&sb, &commits);
    let before = state(&sb, &col);
    assert_eq!(told(pulled(&sb, &col)), rename_mine("g"));
    assert_eq!(state(&sb, &col), before);
}

/// Two commits of mine that the replay keeps, beside one of theirs.
const KEPT: [Made<'static>; 4] = [
    (&[("k", "k\n")], &[]),
    (&[("k", "k\n"), ("m", "m\n")], &[0]),
    (&[("k", "k\n"), ("m", "m\n"), ("n", "n\n")], &[1]),
    (&[("k", "k\n"), ("t", "t\n")], &[0]),
];

/// Two commits of mine that become one: the second takes back what the team has too.
const JOINED: [Made<'static>; 4] = [
    (&[("k", "k\n")], &[]),
    (&[("k", "k\n"), ("new", "n\n")], &[0]),
    (&[("k", "k\n"), ("users", "n\n")], &[1]),
    (&[("k", "k\n"), ("new", "n\n")], &[0]),
];

const JOINED_ENDS: Files<'static> = &[("k", "k\n"), ("new", "n\n"), ("users", "n\n")];

/// Both sides changed `k`.
const CLASH: [Made<'static>; 3] = [
    (&[("k", "k\n")], &[]),
    (&[("k", "mine\n")], &[0]),
    (&[("k", "theirs\n")], &[0]),
];

/// No worktree, folder, open merge or rebase, or ref of a pull is left.
fn nothing_left(sb: &Sandbox, col: &Path) {
    let names = fs::read_dir(col.join(".git")).unwrap();
    let names = names.map(|entry| entry.unwrap().file_name().into_string().unwrap());
    let ours: Vec<_> = names
        .filter(|name| name.starts_with("apinata-replay-") || name.starts_with("apinata-move-"))
        .collect();
    assert!(ours.is_empty(), "{ours:?}");
    let list = sb.git(col, &["worktree", "list", "--porcelain"]);
    let trees = list.lines().filter(|line| line.starts_with("worktree "));
    assert_eq!(trees.count(), 1, "{list}");
    // Every pull notes the team's last tip below `team/`.
    let refs = ["for-each-ref", "--format=%(refname)", "refs/apinata"];
    let refs = sb.git(col, &refs);
    let ours = refs
        .lines()
        .filter(|name| !name.starts_with("refs/apinata/team/"));
    assert_eq!(ours.collect::<Vec<_>>(), ["refs/apinata/pre-sync"]);
    assert!(no_rebase_left(col) && !col.join(".git/MERGE_HEAD").exists());
}

#[cfg(unix)]
#[test]
fn the_merge_asks_for_no_signature() {
    let sb = Sandbox::new();
    let (col, tip) = clone_of(&sb, &KEPT);
    let asked = sb.path().join("asked");
    let lines = format!("echo x >> '{}'\n{SIGNED}", asked.display());
    signs_with(&sb, &col, &lines);
    let want = [("k", "k\n"), ("m", "m\n"), ("n", "n\n"), ("t", "t\n")];
    goes_through(&sb, &col, &tip, 2, &want);
    assert_eq!(fs::read_to_string(asked).unwrap(), "x\nx\n");
}

#[cfg(unix)]
#[test]
fn the_one_commit_is_signed_when_i_sign() {
    let sb = Sandbox::new();
    let (col, tip) = clone_of(&sb, &JOINED);
    signs_with(&sb, &col, SIGNED);
    goes_through(&sb, &col, &tip, 1, JOINED_ENDS);
    let made = sb.git(&col, &["cat-file", "commit", "HEAD"]);
    assert!(made.contains("\ngpgsig "), "{made}");
    assert_eq!(subjects(&sb, &col), ONE);
}

// The replay of my commits signs once, so only the one commit fails.
#[cfg(unix)]
#[test]
fn the_one_commit_that_cannot_be_signed_changes_nothing() {
    let sb = Sandbox::new();
    let (col, _) = clone_of(&sb, &JOINED);
    let once = sb.path().join("signed-once");
    let lines = format!(
        "if [ -e '{0}' ]; then echo 'no such key' >&2; exit 2; fi\n: > '{0}'\n{SIGNED}",
        once.display()
    );
    signs_with(&sb, &col, &lines);
    let before = state(&sb, &col);
    let said = told(pulled(&sb, &col));
    assert!(said.contains("no such key"), "{said}");
    assert!(once.exists());
    assert_eq!(state(&sb, &col), before);
    nothing_left(&sb, &col);
}

#[test]
fn a_pull_leaves_nothing_however_the_merge_ends() {
    for commits in [&KEPT[..], &JOINED, &CLASH] {
        let sb = Sandbox::new();
        let (col, _) = clone_of(&sb, commits);
        pulled(&sb, &col).unwrap();
        nothing_left(&sb, &col);
    }
}

// As when git leaves no open merge behind: the fallback needs none.
#[cfg(unix)]
#[test]
fn a_merge_that_fails_takes_the_fallback() {
    for (commits, shown, want) in [
        (&JOINED[..], &[][..], JOINED_ENDS),
        (
            &CLASH,
            &[("k", ConflictKind::BothChanged)],
            &[("k", "theirs\n")],
        ),
    ] {
        let sb = Sandbox::new();
        let (col, _) = clone_of(&sb, commits);
        let fail = "echo broken >&2; exit 128";
        let opts = crate::git_sync::wrapped(&sb, "failing", "merge", fail, "").0;
        let copies = sb.path().join("copies");
        let got = rebase_pull(&col, &copies, &CancelFlag::new(), &opts).unwrap();
        let RebasePulled::Conflicted { paths, .. } = &got else {
            panic!("expected the fallback, got {got:?}");
        };
        assert_eq!(kinds(paths), shown);
        holds(&sb, &col, want);
        nothing_left(&sb, &col);
    }
}

// Another window clears the folder: that is no clash, and the next pull goes through.
#[cfg(unix)]
#[test]
fn a_merge_whose_folder_is_cleared_changes_nothing() {
    let sb = Sandbox::new();
    let (col, tip) = clone_of(&sb, &JOINED);
    let before = state(&sb, &col);
    let clear = "rm -f .git; exit 1";
    let opts = crate::git_sync::wrapped(&sb, "clearing", "merge", clear, "").0;
    let copies = sb.path().join("copies");
    told(rebase_pull(&col, &copies, &CancelFlag::new(), &opts));
    assert_eq!(state(&sb, &col), before);
    nothing_left(&sb, &col);
    goes_through(&sb, &col, &tip, 1, JOINED_ENDS);
}

// What an app that was closed during a merge leaves: the folder, git's record, a locked index.
#[test]
fn the_next_pull_clears_a_merge_that_was_cut_off() {
    let sb = Sandbox::new();
    let (col, tip) = clone_of(&sb, &JOINED);
    let cut = ".git/apinata-replay-cut";
    let add = ["worktree", "add", "-q", "--no-checkout", "--detach", cut];
    sb.git(&col, &add);
    let record = col.join(".git/worktrees/apinata-replay-cut");
    write(&record, "MERGE_HEAD", &format!("{tip}\n"));
    write(&record, "index.lock", "");
    goes_through(&sb, &col, &tip, 1, JOINED_ENDS);
    nothing_left(&sb, &col);
    assert!(!record.exists());
}

/// Has a merge driver settle `f`.
const RULE: &str = "f merge=keep\n";

#[test]
fn a_merge_driver_decides_as_it_does_in_a_rebase() {
    let sb = Sandbox::new();
    let commits: [Made<'_>; 3] = [
        (&[(".gitattributes", RULE), ("f", "a\n")], &[]),
        (
            &[(".gitattributes", RULE), ("f", "mine\n"), ("n", "n\n")],
            &[0],
        ),
        (&[(".gitattributes", RULE), ("f", "theirs\n")], &[0]),
    ];
    let (col, tip) = clone_of(&sb, &commits);
    // A driver that changes nothing keeps the side git calls ours, which is the team's.
    sb.git(&col, &["config", "merge.keep.driver", "true"]);
    let want = [(".gitattributes", RULE), ("f", "theirs\n"), ("n", "n\n")];
    goes_through(&sb, &col, &tip, 1, &want);
    assert_eq!(subjects(&sb, &col), "c1\n");
}

#[test]
fn lines_of_both_sides_are_joined_where_the_team_asks_for_it() {
    let sb = Sandbox::new();
    let union = "f merge=union\n";
    let commits: [Made<'_>; 4] = [
        (&[(".gitattributes", union), ("f", "a\n")], &[]),
        (&[(".gitattributes", union), ("f", "a\nm1\n")], &[0]),
        (&[(".gitattributes", union), ("f", "a\nm1\nm2\n")], &[1]),
        (&[(".gitattributes", union), ("f", "a\nt\n")], &[0]),
    ];
    let (col, tip) = clone_of(&sb, &commits);
    let want = [(".gitattributes", union), ("f", "a\nt\nm1\nm2\n")];
    goes_through(&sb, &col, &tip, 2, &want);
}

// The mark of my deleted `a` is a file where the mark of `a/x` would have its folder.
#[test]
fn a_file_i_made_a_folder_is_shown_with_two_bases() {
    let sb = Sandbox::new();
    let commits: [Made<'_>; 5] = [
        (&[("k", "k\n")], &[]),
        (&[("a", "a\n"), ("k", "k\n")], &[0]),
        (&[("a/x", "x\n"), ("k", "k\n")], &[0]),
        (&[("a/x", "x\n"), ("k", "k\n"), ("m", "m\n")], &[1, 2]),
        (&[("a", "edit\n"), ("k", "k\n")], &[1, 2]),
    ];
    let (col, tip) = clone_of(&sb, &commits);
    let shown = [("a", I_DELETED), ("a/x", TEAM_DELETED)];
    let want = [("a", "edit\n"), ("k", "k\n"), ("m", "m\n")];
    clashes(&sb, &col, &tip, &shown, &want);
    assert_eq!(text(&sb.path().join("copies"), "a/x"), "x\n");
    assert!(sb.path().join("copies.deleted/a").is_file());
}

#[test]
fn after_a_replaced_history_a_file_i_made_a_folder_is_shown() {
    let sb = Sandbox::new();
    let secret = format!("{LONG}{TOKEN}");
    let commits: [Made<'_>; 6] = [
        (&[("f", LONG), ("k", "k\n")], &[]),
        (&[("f", &secret), ("k", "k\n")], &[0]),
        (&[("f", &secret), ("k", "same\n")], &[1]),
        (&[("f", &secret), ("k", "mine\n")], &[2]),
        (&[("f/x", &secret), ("k", "mine\n")], &[3]),
        (&[("f", LONG), ("k", "same\n")], &[0]),
    ];
    let col = replaced(&sb, &commits);
    let shown = [("f", I_DELETED), ("f/x", TEAM_DELETED), ("k", BOTH)];
    let want = [("f", LONG), ("k", "same\n")];
    follows(pulled, &sb, &col, &shown, "", &want);
    assert_eq!(text(&sb.path().join("copies"), "f/x"), secret);
}
