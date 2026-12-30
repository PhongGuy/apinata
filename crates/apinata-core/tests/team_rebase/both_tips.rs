//! What two histories come to: each test makes its commits from scratch, so that merges, several
//! merge bases and none at all are as easy to write as a line of commits.

use super::case_pairs::{pulled, squashed, told};
use super::file_against_folder::{commit_mine, nothing_kept};
use super::half_done::{snapshot, text};
use super::own_files::on_main;
use super::*;
use crate::git_sync::unborn;

use apinata_core::{commit_all, push};

type Files<'a> = &'a [(&'a str, &'a str)];

/// A commit: all of its files, and its parents as places in the list.
type Made<'a> = (Files<'a>, &'a [usize]);

const LONG: &str = "1\n2\n3\n4\n5\n6\n7\n8\n";

/// A clone at the last commit but one of `commits`, whose team is at the last one, and that tip.
fn clone_of(sb: &Sandbox, commits: &[Made<'_>]) -> (PathBuf, String) {
    let col = base_with(sb, &[]);
    sb.git(&col, &["rm", "-rq", "."]);
    let mut ids: Vec<String> = Vec::new();
    for (at, (files, parents)) in commits.iter().enumerate() {
        sb.git(&col, &["read-tree", "--empty"]);
        for (name, text) in *files {
            write(sb.path(), "blob", text);
            let blob = sb.path().join("blob");
            let id = sb.git(&col, &["hash-object", "-w", blob.to_str().unwrap()]);
            let entry = format!("100644,{},{name}", id.trim());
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
