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
