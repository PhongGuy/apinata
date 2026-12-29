//! A pull never replaces a file of mine that git does not track here: it stops and names it.

use super::case_pairs::{ignores_case, pulled, theirs};
use super::half_done::{marked, snapshot, text};
use super::*;

use std::collections::BTreeMap;

use apinata_core::commit_all;

const SECRET: &str = "TOKEN=mine-only\n";
const TEAMS: &str = "TOKEN=team\n";

type Go = fn(&Sandbox, &Path) -> Result<RebasePulled, SyncError>;

/// A clone holding `files` that ignores `.env`, the folder `ig` and every `.own` name, by rules
/// that only this clone has.
fn clone_with(sb: &Sandbox, files: &[(&str, Option<&str>)]) -> PathBuf {
    let col = base_with(sb, files);
    write(&col, ".git/info/exclude", ".env\nig/\n*.own\n");
    col
}

/// Branches with HEAD marked, the index, git's own ignore rules, the files.
fn state(sb: &Sandbox, col: &Path) -> (String, String, String, BTreeMap<PathBuf, String>) {
    let format = "--format=%(HEAD) %(refname) %(objectname)";
    let heads = sb.git(col, &["for-each-ref", format, "refs/heads"]);
    let index = sb.git(col, &["ls-files", "-s"]);
    (heads, index, text(col, ".git/info/exclude"), snapshot(col))
}

/// `go` names exactly `want`, changes nothing, and leaves nothing that a commit would send.
fn stopped(go: Go, sb: &Sandbox, col: &Path, want: &[&str]) {
    let before = state(sb, col);
    match go(sb, col) {
        Err(SyncError::InTheWay { paths }) => assert_eq!(paths, want),
        other => panic!("wanted {want:?} in the way, got {other:?}"),
    }
    assert_eq!(state(sb, col), before);
    assert!(clean(sb, col));
    assert!(!marked(sb, col), "no move was recorded");
    for left in ["copies", "copies.deleted"] {
        assert!(!sb.path().join(left).exists(), "{left}");
    }
    assert!(commit_all(col, "m", &sb.options()).unwrap().is_none());
}

#[test]
fn an_ignored_file_survives_a_pull() {
    for unpushed in [false, true] {
        let sb = Sandbox::new();
        let col = clone_with(&sb, &[]);
        write(&col, ".env", SECRET);
        write(&col, "ig/a.yml", "mine\n");
        if unpushed {
            edit(&sb, &col, &[("c.txt", Some("c\n"))]);
        }
        let added = [
            (".env", Some(TEAMS)),
            ("ig/a.yml", Some("theirs\n")),
            ("x.txt", Some("x\n")),
        ];
        let tip = teammate(&sb, &added);
        for _ in 0..2 {
            stopped(pulled, &sb, &col, &[".env", "ig/a.yml"]);
        }
        let away = sb.path().join("away");
        fs::rename(col.join(".env"), &away).unwrap();
        stopped(pulled, &sb, &col, &["ig/a.yml"]);
        fs::remove_file(col.join("ig/a.yml")).unwrap();

        pulled(&sb, &col).unwrap();
        sb.git(&col, &["merge-base", "--is-ancestor", &tip, "HEAD"]);
        assert_eq!(text(&col, ".env"), TEAMS, "unpushed: {unpushed}");
        assert_eq!(text(&col, "ig/a.yml"), "theirs\n");
        assert_eq!(fs::read_to_string(&away).unwrap(), SECRET);
        assert!(clean(&sb, &col));
    }
}

#[test]
fn a_dropped_ignore_rule_does_not_expose_env() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[(".gitignore", Some(".env\n"))]);
    write(&col, ".git/info/exclude", "");
    write(&col, ".env", SECRET);
    theirs(&sb, &[(".gitignore", None), (".env", Some(TEAMS))]);
    stopped(pulled, &sb, &col, &[".env"]);
}

#[test]
fn my_env_in_capitals_is_refused() {
    let sb = Sandbox::new();
    let col = clone_with(&sb, &[]);
    if !ignores_case(&col) {
        return;
    }
    write(&col, ".ENV", SECRET);
    teammate(&sb, &[(".env", Some(TEAMS))]);
    stopped(pulled, &sb, &col, &[".env"]);
}

#[test]
fn the_text_names_up_to_five_files() {
    let told = |count: usize| {
        let paths = (1..=count).map(|n| format!("f{n}")).collect();
        SyncError::InTheWay { paths }.to_string()
    };
    assert_eq!(
        told(1),
        "Nothing was pulled: it would replace your own f1, which git does not track. Move it to \
         another folder, then pull again."
    );
    assert_eq!(
        told(7),
        "Nothing was pulled: it would replace your own f1, f2, f3, f4, f5 and 2 more, which git \
         does not track. Move them to another folder, then pull again."
    );
}

type Files<'a> = &'a [(&'a str, Option<&'a str>)];

/// A teammate's commit of what `stage` put into the seed's index; returns the new tip.
fn on_main(sb: &Sandbox, stage: impl Fn(&Path)) -> String {
    let seed = sb.path().join("seed");
    sb.git(&seed, &["switch", "-q", "main"]);
    sb.git(&seed, &["pull", "-q", "--ff-only", "origin", "main"]);
    stage(&seed);
    sb.git(&seed, &["commit", "-q", "-m", "theirs"]);
    sb.git(&seed, &["push", "-q", "origin", "main"]);
    rev(sb, &seed, "HEAD")
}

#[test]
fn a_folder_and_a_file_in_each_others_place_are_refused() {
    // The base, my file, what a teammate commits, the name I am told.
    let rows: [(Files<'_>, &str, Files<'_>, &str); 4] = [
        (
            &[("d/r.yml", Some("r\n"))],
            "d/.env",
            &[("d/r.yml", None), ("d", Some("file\n"))],
            "d/.env",
        ),
        (
            &[],
            "ig/deep/mine",
            &[("ig", Some("file\n"))],
            "ig/deep/mine",
        ),
        (&[], "x.own", &[("x.own/a.yml", Some("a\n"))], "x.own"),
        (&[], "ig/y", &[("ig/y/deep/a.yml", Some("a\n"))], "ig/y"),
    ];
    for (base, mine, added, told) in rows {
        let sb = Sandbox::new();
        let col = clone_with(&sb, base);
        write(&col, mine, SECRET);
        theirs(&sb, added);
        stopped(pulled, &sb, &col, &[told]);
    }
}

#[test]
fn a_folder_that_loses_nothing_does_not_stop_a_pull() {
    let sb = Sandbox::new();
    let base = [("d/r.yml", Some("r\n")), ("f", Some("f\n"))];
    let col = clone_with(&sb, &base);
    write(&col, "ig/mine", SECRET);
    fs::create_dir_all(col.join("e.own/empty")).unwrap();
    theirs(
        &sb,
        &[
            ("ig/a.yml", Some("a\n")),
            ("e.own", Some("file\n")),
            ("d/r.yml", None),
            ("d", Some("file\n")),
            ("f", None),
            ("f/r.yml", Some("r\n")),
        ],
    );
    pulled(&sb, &col).unwrap();
    assert_eq!(text(&col, "ig/mine"), SECRET);
    for (rel, now) in [("ig/a.yml", "a\n"), ("e.own", "file\n"), ("d", "file\n")] {
        assert_eq!(text(&col, rel), now);
    }
    assert_eq!(text(&col, "f/r.yml"), "r\n");
    assert!(clean(&sb, &col));
}

#[cfg(unix)]
#[test]
fn a_link_is_refused_and_never_followed() {
    use std::os::unix::fs::symlink;
    // My link, what it leads to, what a teammate adds.
    for (mine, to, added) in [
        ("l.own", "outside/a", "l.own"),
        ("p.own", "outside", "p.own/a"),
        ("gone.own", "nowhere", "gone.own"),
    ] {
        let sb = Sandbox::new();
        let col = clone_with(&sb, &[]);
        write(sb.path(), "outside/a", "same\n");
        symlink(sb.path().join(to), col.join(mine)).unwrap();
        // The same text as the file behind the link, which is not what would be replaced.
        teammate(&sb, &[(added, Some("same\n"))]);
        stopped(pulled, &sb, &col, &[mine]);
    }
    let sb = Sandbox::new();
    let col = clone_with(&sb, &[]);
    write(&col, "k.own", "a.txt");
    on_main(&sb, |seed| {
        symlink("a.txt", seed.join("k.own")).unwrap();
        sb.git(seed, &["add", "k.own"]);
    });
    stopped(pulled, &sb, &col, &["k.own"]);
}

#[test]
fn a_repository_of_mine_is_refused_by_its_folder() {
    let sb = Sandbox::new();
    let col = clone_with(&sb, &[]);
    sb.git(&col, &["init", "-q", "-b", "main", "n.own"]);
    write(&col, "n.own/a", "a\n");
    sb.commit_all(&col.join("n.own"), "a");
    teammate(&sb, &[("n.own", Some("file\n"))]);
    stopped(pulled, &sb, &col, &["n.own"]);
}
