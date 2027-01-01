//! A pull never replaces a file of mine that git does not track here: it stops and names it.

use super::case_pairs::{ignores_case, pulled, squashed, theirs, there_and_back};
use super::half_done::{marked, snapshot, text};
use super::nested::empty;
use super::*;

use std::collections::BTreeMap;

use apinata_core::{
    Branch, SwitchError, Switched, branches, commit_all, pull as plain_pull, remote_branches,
    switch_branch, switch_to_remote,
};

const SECRET: &str = "TOKEN=mine-only\n";
const TEAMS: &str = "TOKEN=team\n";

pub(super) type Go = fn(&Sandbox, &Path) -> Result<RebasePulled, SyncError>;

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
    refused(go, sb, col, want);
    assert!(commit_all(col, "m", &sb.options()).unwrap().is_none());
}

/// `go` names exactly `want` and changes nothing.
fn refused(go: Go, sb: &Sandbox, col: &Path, want: &[&str]) {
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
pub(super) fn on_main(sb: &Sandbox, stage: impl Fn(&Path)) -> String {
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
fn a_folder_by_the_name_of_my_env_is_refused() {
    for go in [by_hand as Go, pulled as Go] {
        let sb = Sandbox::new();
        let col = clone_with(&sb, &[]);
        write(&col, ".env", SECRET);
        teammate(&sb, &[(".env/x", Some("x\n"))]);
        for _ in 0..2 {
            stopped(go, &sb, &col, &[".env"]);
        }
        assert_eq!(text(&col, ".env"), SECRET);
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

/// Puts a submodule at `rel`, at the commit `at`, into the seed's index.
pub(super) fn add_submodule(sb: &Sandbox, seed: &Path, rel: &str, at: &str) {
    let entry = format!("160000,{at},{rel}");
    sb.git(seed, &["update-index", "--add", "--cacheinfo", &entry]);
}

/// A clone whose `sub` is an empty submodule folder, at the commit `at`.
fn with_sub(sb: &Sandbox, at: &str) -> PathBuf {
    let col = clone_with(sb, &[]);
    on_main(sb, |seed| add_submodule(sb, seed, "sub", at));
    sb.git(&col, &["pull", "-q", "--ff-only"]);
    col
}

/// A teammate puts a file in the place of `sub`.
fn file_for_sub(sb: &Sandbox) {
    on_main(sb, |seed| {
        let entry = format!("100644,{},sub", rev(sb, seed, "HEAD:a.txt"));
        sb.git(seed, &["update-index", "--force-remove", "sub"]);
        sb.git(seed, &["update-index", "--add", "--cacheinfo", &entry]);
    });
}

/// A clone with `sub` checked out, which tracks `s.txt` and ignores `*.log`, while a teammate
/// put a file in its place. Its repository is `sub.git` in the sandbox, or its own `.git` folder.
fn checked_out(sb: &Sandbox, own_folder: bool) -> PathBuf {
    let lib = sb.repo("lib");
    write(&lib, "s.txt", "s\n");
    write(&lib, ".gitignore", "*.log\n");
    sb.commit_all(&lib, "lib");
    let col = with_sub(sb, &rev(sb, &lib, "HEAD"));
    let apart = format!("--separate-git-dir={}", sb.path().join("sub.git").display());
    let mut args = vec!["clone", "-q"];
    if !own_folder {
        args.push(&apart);
    }
    args.extend([lib.to_str().unwrap(), "sub"]);
    sb.git(&col, &args);
    file_for_sub(sb);
    assert!(clean(sb, &col));
    col
}

/// Git no longer shows what changed inside a submodule.
fn hide_submodules(sb: &Sandbox, col: &Path) {
    sb.git(col, &["config", "diff.ignoreSubmodules", "all"]);
}

#[test]
fn an_added_submodule_conflicts_only_with_a_file() {
    let sb = Sandbox::new();
    let col = clone_with(&sb, &[]);
    write(&col, "m.own", SECRET);
    let at = rev(&sb, &col, "HEAD");
    on_main(&sb, |seed| add_submodule(&sb, seed, "m.own", &at));
    stopped(pulled, &sb, &col, &["m.own"]);
    fs::remove_file(col.join("m.own")).unwrap();
    write(&col, "m.own/f", SECRET);
    pulled(&sb, &col).unwrap();
    assert_eq!(text(&col, "m.own/f"), SECRET);
}

#[test]
fn a_file_in_a_submodule_folder_that_was_never_filled_is_kept() {
    let sb = Sandbox::new();
    let lib = sb.repo("lib");
    write(&lib, "s.txt", "s\n");
    sb.commit_all(&lib, "lib");
    let col = with_sub(&sb, &rev(&sb, &lib, "HEAD"));
    write(&col, "sub/work", SECRET);
    file_for_sub(&sb);
    stopped(pulled, &sb, &col, &["sub/work"]);
    fs::remove_file(col.join("sub/work")).unwrap();
    pulled(&sb, &col).unwrap();
    assert_eq!(text(&col, "sub"), "a\n");
}

#[test]
fn a_clean_submodule_does_not_stop_a_pull() {
    let sb = Sandbox::new();
    let col = checked_out(&sb, false);
    pulled(&sb, &col).unwrap();
    assert_eq!(text(&col, "sub"), "a\n");
    assert!(clean(&sb, &col));
}

#[test]
fn my_file_in_a_submodule_is_refused_until_it_is_away() {
    let sb = Sandbox::new();
    let col = checked_out(&sb, false);
    write(&col, "sub/w.log", SECRET);
    stopped(pulled, &sb, &col, &["sub/w.log"]);
    let away = sb.path().join("away");
    fs::rename(col.join("sub/w.log"), &away).unwrap();
    pulled(&sb, &col).unwrap();
    assert_eq!(text(&col, "sub"), "a\n");
    assert_eq!(fs::read_to_string(&away).unwrap(), SECRET);
}

#[test]
fn an_edit_in_a_submodule_is_kept() {
    let sb = Sandbox::new();
    let col = checked_out(&sb, false);
    write(&col, "sub/s.txt", "edited\n");
    let before = state(&sb, &col);
    let got = pulled(&sb, &col);
    assert!(
        matches!(&got, Err(SyncError::InTheWay { paths }) if *paths == ["sub/s.txt"]),
        "{got:?}"
    );
    assert_eq!(state(&sb, &col), before);
    assert!(!marked(&sb, &col), "no move was recorded");
    hide_submodules(&sb, &col);
    stopped(pulled, &sb, &col, &["sub/s.txt"]);
    assert_eq!(text(&col, "sub/s.txt"), "edited\n");
}

#[test]
fn a_commit_in_a_submodule_survives() {
    let sb = Sandbox::new();
    let col = checked_out(&sb, false);
    write(&col, "sub/s.txt", "mine\n");
    sb.commit_all(&col.join("sub"), "mine");
    let at = || (state(&sb, &col), rev(&sb, &col.join("sub"), "HEAD"));
    let before = at();
    for hidden in [false, true] {
        if hidden {
            hide_submodules(&sb, &col);
        }
        let got = pulled(&sb, &col);
        assert!(
            matches!(&got, Err(SyncError::RepositoryInTheWay { path, submodule: false, tracked: false })
                if path == "sub"),
            "{got:?}"
        );
        assert_eq!(at(), before);
        assert!(!marked(&sb, &col), "no move was recorded");
    }
    empty(&sb, &col.join("sub"));
    pulled(&sb, &col).unwrap();
    assert_eq!(text(&col, "sub"), "a\n");
    let kept = sb.path().join("sub.git");
    let args = [
        "--git-dir",
        kept.to_str().unwrap(),
        "log",
        "-1",
        "--format=%s",
        "main",
    ];
    assert_eq!(sb.git(sb.path(), &args), "mine\n");
}

#[test]
fn a_submodule_that_holds_its_own_repository_is_refused() {
    let sb = Sandbox::new();
    let col = checked_out(&sb, true);
    stopped(pulled, &sb, &col, &["sub"]);
}

/// As [`checked_out`], where `sub` also holds a submodule `in` that ignores `*.log`.
fn checked_out_twice(sb: &Sandbox) -> PathBuf {
    let inner = sb.repo("inner");
    write(&inner, "i.txt", "i\n");
    write(&inner, ".gitignore", "*.log\n");
    sb.commit_all(&inner, "inner");
    let lib = sb.repo("lib");
    write(&lib, "s.txt", "s\n");
    sb.commit_all(&lib, "lib");
    add_submodule(sb, &lib, "in", &rev(sb, &inner, "HEAD"));
    sb.git(&lib, &["commit", "-q", "-m", "in"]);
    let col = with_sub(sb, &rev(sb, &lib, "HEAD"));
    for (from, to) in [(&lib, "sub"), (&inner, "sub/in")] {
        let name = to.replace('/', "-");
        let apart = format!("--separate-git-dir={}", sb.path().join(name).display());
        sb.git(&col, &["clone", "-q", &apart, from.to_str().unwrap(), to]);
    }
    file_for_sub(sb);
    assert!(clean(sb, &col));
    col
}

#[test]
fn a_submodule_in_a_submodule_is_looked_into() {
    let sb = Sandbox::new();
    let col = checked_out_twice(&sb);
    write(&col, "sub/in/w.log", SECRET);
    stopped(pulled, &sb, &col, &["sub/in/w.log"]);
    fs::remove_file(col.join("sub/in/w.log")).unwrap();
    pulled(&sb, &col).unwrap();
    assert_eq!(text(&col, "sub"), "a\n");
    assert!(clean(&sb, &col));
}

#[test]
fn a_submodule_that_a_sparse_checkout_leaves_out_does_not_stop_a_pull() {
    let sb = Sandbox::new();
    let col = with_sub(&sb, &"1".repeat(40));
    sb.git(
        &col,
        &["sparse-checkout", "set", "--no-cone", "/*", "!/sub"],
    );
    let _ = fs::remove_dir(col.join("sub"));
    assert!(clean(&sb, &col) && !col.join("sub").exists());
    file_for_sub(&sb);
    pulled(&sb, &col).unwrap();
    assert_eq!(rev(&sb, &col, "HEAD"), rev(&sb, &col, "@{u}"));
    assert!(clean(&sb, &col));
}

#[test]
fn an_edit_that_git_was_told_not_to_look_at_in_a_submodule_is_kept() {
    for mark in ["--assume-unchanged", "--skip-worktree"] {
        let sb = Sandbox::new();
        let col = checked_out(&sb, false);
        sb.git(&col.join("sub"), &["update-index", mark, "s.txt"]);
        write(&col, "sub/s.txt", "edited\n");
        stopped(pulled, &sb, &col, &["sub/s.txt"]);
    }
}

#[test]
fn the_same_content_passes() {
    // The last row: a teammate stored the line endings of Windows, which `git add` here would not.
    for (autocrlf, mine, theirs) in [
        ("false", "HOST=a\n", "HOST=a\n"),
        ("true", "HOST=a\r\n", "HOST=a\n"),
        ("true", "HOST=a\r\n", "HOST=a\r\n"),
    ] {
        let sb = Sandbox::new();
        let col = clone_with(&sb, &[]);
        sb.git(&col, &["config", "core.autocrlf", autocrlf]);
        let mut names = vec![".env", " lead.own", "caf\u{e9}.own", "ig/a b.own"];
        // Windows allows none of these in a name.
        if cfg!(unix) {
            names.extend(["q\"t.own", "back\\slash.own", "new\nline.own", "end\r.own"]);
        }
        for name in &names {
            write(&col, name, mine);
        }
        write(&col, "z.own", mine);
        let mut added: Vec<_> = names.iter().map(|n| (*n, Some(theirs))).collect();
        added.push(("z.own", Some("HOST=b\n")));
        let tip = teammate(&sb, &added);
        stopped(pulled, &sb, &col, &["z.own"]);

        fs::remove_file(col.join("z.own")).unwrap();
        pulled(&sb, &col).unwrap();
        assert_eq!(rev(&sb, &col, "HEAD"), tip, "autocrlf {autocrlf}");
        for name in &names {
            assert_eq!(text(&col, name), mine, "{name}");
        }
        assert!(clean(&sb, &col), "autocrlf {autocrlf}");
    }
}

// Only Linux keeps such a name on every disk.
#[cfg(target_os = "linux")]
#[test]
fn a_name_that_is_not_utf8_is_compared_too() {
    use std::os::unix::ffi::OsStrExt as _;
    let sb = Sandbox::new();
    let col = clone_with(&sb, &[]);
    let name = std::ffi::OsStr::from_bytes(b"caf\xe9.own");
    fs::write(col.join(name), "same\n").unwrap();
    on_main(&sb, |seed| {
        fs::write(seed.join(name), "same\n").unwrap();
        sb.git(seed, &["add", "-A"]);
    });
    pulled(&sb, &col).unwrap();
    assert!(clean(&sb, &col));
}

#[test]
fn a_file_git_cannot_read_is_in_the_way() {
    let sb = Sandbox::new();
    let col = clone_with(&sb, &[]);
    for (key, value) in [("clean", "false"), ("smudge", "cat"), ("required", "true")] {
        sb.git(&col, &["config", &format!("filter.bad.{key}"), value]);
    }
    write(&col, ".git/info/attributes", "x.own filter=bad\n");
    write(&col, "x.own", "mine\n");
    teammate(&sb, &[("x.own", Some("theirs\n"))]);
    stopped(pulled, &sb, &col, &["x.own"]);
}

#[test]
fn system_files_do_not_stop_a_pull() {
    // The usual names, then other spellings of them.
    for names in [
        [".DS_Store", "Thumbs.db", "desktop.ini"],
        [".ds_store", "thumbs.db", "Desktop.INI"],
    ] {
        let sb = Sandbox::new();
        let col = clone_with(&sb, &[("d/r.yml", Some("r\n"))]);
        write(&col, ".git/info/exclude", &names.join("\n"));
        let mut added = vec![("d/r.yml", None), ("d", Some("file\n"))];
        for name in names {
            write(&col, name, "mine\n");
            write(&col, &format!("d/{name}"), "mine\n");
            added.push((name, Some("theirs\n")));
        }
        theirs(&sb, &added);
        pulled(&sb, &col).unwrap();
        for name in names {
            assert_eq!(text(&col, name), "theirs\n");
        }
        assert_eq!(text(&col, "d"), "file\n");
        assert!(clean(&sb, &col));
    }
}

pub(super) fn by_hand(sb: &Sandbox, col: &Path) -> Result<RebasePulled, SyncError> {
    let done = plain_pull(col, &CancelFlag::new(), &sb.options())?;
    Ok(RebasePulled::FastForwarded { to: done.to })
}

/// Both sides changed `b.txt`, and a teammate added `.env`.
fn conflicting(sb: &Sandbox) -> PathBuf {
    let col = clone_with(
        sb,
        &[("b.txt", Some("base\n")), ("gone.txt", Some("base\n"))],
    );
    edit(sb, &col, &[("b.txt", Some("mine\n")), ("gone.txt", None)]);
    let added = [
        ("b.txt", Some("theirs\n")),
        ("gone.txt", Some("theirs\n")),
        (".env", Some(TEAMS)),
    ];
    teammate(sb, &added);
    col
}

#[test]
fn a_refused_fallback_leaves_no_copy() {
    let sb = Sandbox::new();
    let col = conflicting(&sb);
    write(&col, ".env", SECRET);
    stopped(pulled, &sb, &col, &[".env"]);
    fs::remove_file(col.join(".env")).unwrap();
    let got = pulled(&sb, &col).unwrap();
    assert!(matches!(got, RebasePulled::Conflicted { .. }), "{got:?}");
    assert_eq!(text(&col, ".env"), TEAMS);
    let copy = sb.path().join("copies/b.txt");
    assert_eq!(fs::read_to_string(copy).unwrap(), "mine\n");
}

#[cfg(unix)]
#[test]
fn a_file_saved_while_the_conflicts_are_read_is_kept() {
    let sb = Sandbox::new();
    let col = conflicting(&sb);
    let head = rev(&sb, &col, "HEAD");
    let save = format!("printf 'TOKEN=late\\n' > '{}'", col.join(".env").display());
    let (opts, _) = crate::git_sync::wrapped(&sb, "late", "blob", &save, "");
    let copies = sb.path().join("copies");
    let got = rebase_pull(&col, &copies, &CancelFlag::new(), &opts);
    assert!(
        matches!(&got, Err(SyncError::InTheWay { paths }) if *paths == [".env"]),
        "{got:?}"
    );
    assert_eq!(text(&col, ".env"), "TOKEN=late\n");
    assert_eq!(rev(&sb, &col, "HEAD"), head);
    for left in ["copies", "copies.deleted"] {
        assert!(!sb.path().join(left).exists(), "{left}");
    }
}

#[test]
fn a_file_i_stopped_tracking_stays_after_a_conflict() {
    let sb = Sandbox::new();
    let base = [
        ("b.txt", Some("base\n")),
        ("x.own", Some("same\n")),
        ("gone.own", Some("same\n")),
    ];
    let col = clone_with(&sb, &base);
    sb.git(&col, &["rm", "-q", "--cached", "x.own"]);
    edit(&sb, &col, &[("b.txt", Some("mine\n")), ("gone.own", None)]);
    teammate(&sb, &[("b.txt", Some("theirs\n"))]);
    let got = pulled(&sb, &col).unwrap();
    assert!(matches!(got, RebasePulled::Conflicted { .. }), "{got:?}");
    assert_eq!(text(&col, "x.own"), "same\n");
    assert!(
        !col.join("gone.own").exists(),
        "what I deleted stays deleted"
    );
    assert_eq!(sb.git(&col, &["ls-files", "*.own"]), "");
    assert!(clean(&sb, &col));
}

#[test]
fn a_squash_that_only_moves_forward_keeps_my_file() {
    for unpushed in [false, true] {
        let sb = Sandbox::new();
        let col = clone_with(&sb, &[]);
        write(&col, ".env", SECRET);
        if unpushed {
            there_and_back(&sb, &col);
        }
        let tip = teammate(&sb, &[(".env", Some(TEAMS))]);
        stopped(squashed, &sb, &col, &[".env"]);
        fs::remove_file(col.join(".env")).unwrap();
        squashed(&sb, &col).unwrap();
        assert_eq!(rev(&sb, &col, "HEAD"), tip, "unpushed: {unpushed}");
    }
}

#[test]
fn a_refused_squash_keeps_one_commit() {
    let sb = Sandbox::new();
    let col = clone_with(&sb, &[]);
    write(&col, ".env", SECRET);
    edit(&sb, &col, &[("c.txt", Some("s3cr3t\n"))]);
    edit(&sb, &col, &[("c.txt", Some("fixed\n"))]);
    teammate(&sb, &[(".env", Some(TEAMS))]);
    let files = snapshot(&col);
    let got = squashed(&sb, &col);
    assert!(matches!(got, Err(SyncError::InTheWay { .. })), "{got:?}");
    assert_eq!(snapshot(&col), files);
    assert!(clean(&sb, &col));
    fs::remove_file(col.join(".env")).unwrap();
    pulled(&sb, &col).unwrap();
    let sent = sb.git(&col, &["log", "-p", "--format=%h", "@{u}..HEAD"]);
    assert!(sent.contains("fixed") && !sent.contains("s3cr3t"), "{sent}");
    assert_eq!(sb.git(&col, &["rev-list", "--count", "@{u}..HEAD"]), "1\n");
}

#[test]
fn a_pull_by_hand_and_one_that_checks_signatures_keep_my_file() {
    for (go, signed) in [(by_hand as Go, "false"), (pulled as Go, "true")] {
        let sb = Sandbox::new();
        let col = clone_with(&sb, &[]);
        sb.git(&col, &["config", "merge.verifySignatures", signed]);
        write(&col, ".env", SECRET);
        teammate(&sb, &[(".env", Some(TEAMS))]);
        stopped(go, &sb, &col, &[".env"]);
    }
}

// Files that are written and taken back again would show as conflicts after a crash between.
#[cfg(unix)]
#[test]
fn a_refused_fallback_never_wrote_a_copy() {
    let sb = Sandbox::new();
    let col = conflicting(&sb);
    write(&col, ".env", SECRET);
    let (copies, seen) = (sb.path().join("copies"), sb.path().join("seen"));
    let look = format!("[ -e '{}' ] && : > '{}'", copies.display(), seen.display());
    let (opts, log) = crate::git_sync::wrapped(&sb, "look", "diff-tree", &look, "");
    let got = rebase_pull(&col, &copies, &CancelFlag::new(), &opts);
    assert!(matches!(got, Err(SyncError::InTheWay { .. })), "{got:?}");
    assert!(crate::git_sync::logged(&log).contains("diff-tree"));
    assert!(!seen.exists(), "a copy was there before the check");
}

#[cfg(unix)]
#[test]
fn a_file_saved_after_the_copies_takes_them_back() {
    let sb = Sandbox::new();
    let col = conflicting(&sb);
    let before = state(&sb, &col);
    let (copies, mine) = (sb.path().join("copies"), col.join(".env"));
    // The first comparison after the copies are written, which is the move's own.
    let save = format!(
        "[ -e '{0}/b.txt' ] && [ -e '{0}.deleted/gone.txt' ] && printf 'TOKEN=late\\n' > '{1}'",
        copies.display(),
        mine.display()
    );
    let (opts, _) = crate::git_sync::wrapped(&sb, "late", "diff-tree", &save, "");
    let got = rebase_pull(&col, &copies, &CancelFlag::new(), &opts);
    assert!(
        matches!(&got, Err(SyncError::InTheWay { paths }) if *paths == [".env"]),
        "{got:?}"
    );
    assert_eq!(text(&col, ".env"), "TOKEN=late\n");
    fs::remove_file(&mine).unwrap();
    assert_eq!(state(&sb, &col), before);
    assert!(!marked(&sb, &col), "no move was recorded");
    for left in ["copies", "copies.deleted"] {
        assert!(!sb.path().join(left).exists(), "{left}");
    }
}

// Git takes the word HEAD for a path too when a file or folder has that name.
#[test]
fn a_folder_named_head_does_not_stop_a_pull() {
    for folder in ["HEAD", "head"] {
        for (go, unpushed) in [
            (by_hand as Go, false),
            (squashed as Go, false),
            (squashed as Go, true),
        ] {
            let sb = Sandbox::new();
            let rel = format!("{folder}/a.yml");
            let col = clone_with(&sb, &[(&rel, Some("a\n"))]);
            if unpushed {
                there_and_back(&sb, &col);
            }
            write(&col, ".env", SECRET);
            teammate(&sb, &[("x.txt", Some("x\n")), (".env", Some(TEAMS))]);
            stopped(go, &sb, &col, &[".env"]);
            fs::remove_file(col.join(".env")).unwrap();
            go(&sb, &col).unwrap();
            assert_eq!(text(&col, "x.txt"), "x\n", "{folder}, unpushed: {unpushed}");
            assert!(clean(&sb, &col));
        }
    }
}

/// What a teammate does to the submodule `sub`.
#[derive(Clone, Copy, Debug)]
enum Theirs {
    File,
    NewCommit,
    Folder,
    Gone,
}

fn change_sub(sb: &Sandbox, what: Theirs) {
    match what {
        Theirs::File => file_for_sub(sb),
        Theirs::NewCommit => {
            on_main(sb, |seed| add_submodule(sb, seed, "sub", &"2".repeat(40)));
        }
        Theirs::Folder | Theirs::Gone => {
            on_main(sb, |seed| {
                let entry = format!("100644,{},sub/x", rev(sb, seed, "HEAD:a.txt"));
                sb.git(seed, &["update-index", "--force-remove", "sub"]);
                if matches!(what, Theirs::Folder) {
                    sb.git(seed, &["update-index", "--add", "--cacheinfo", &entry]);
                }
            });
        }
    }
}

/// How git was told not to show what is at a submodule: here, or by the team for everybody.
#[derive(Clone, Copy, Debug)]
enum Hidden {
    Here,
    ByTheTeam,
}

/// A clone with the submodule `sub`, never filled, that git does not look at.
fn with_hidden_sub(sb: &Sandbox, hidden: Hidden) -> PathBuf {
    let modules = "[submodule \"sub\"]\n\tpath = sub\n\turl = ./lib\n\tignore = all\n";
    let base = [(".gitmodules", Some(modules))];
    let col = match hidden {
        Hidden::Here => clone_with(sb, &[]),
        Hidden::ByTheTeam => clone_with(sb, &base),
    };
    on_main(sb, |seed| add_submodule(sb, seed, "sub", &"1".repeat(40)));
    sb.git(&col, &["pull", "-q", "--ff-only"]);
    if matches!(hidden, Hidden::Here) {
        hide_submodules(sb, &col);
    }
    col
}

/// Puts a file of mine, or a link to a folder outside, at `rel`.
fn put_mine(sb: &Sandbox, col: &Path, rel: &str, link: bool) {
    #[cfg(unix)]
    if link {
        write(sb.path(), "outside/f", SECRET);
        std::os::unix::fs::symlink(sb.path().join("outside"), col.join(rel)).unwrap();
        return;
    }
    let _ = (sb, link);
    write(col, rel, SECRET);
}

const FILE_OR_LINK: &[bool] = if cfg!(unix) { &[false, true] } else { &[false] };

#[test]
fn my_file_in_the_place_of_a_hidden_submodule_is_refused() {
    let mut lost = Vec::new();
    for what in [Theirs::File, Theirs::NewCommit, Theirs::Folder] {
        for hidden in [Hidden::Here, Hidden::ByTheTeam] {
            for (route, go) in [("automatic", pulled as Go), ("by hand", by_hand as Go)] {
                for &link in FILE_OR_LINK {
                    let sb = Sandbox::new();
                    let col = with_hidden_sub(&sb, hidden);
                    fs::remove_dir(col.join("sub")).unwrap();
                    put_mine(&sb, &col, "sub", link);
                    change_sub(&sb, what);
                    let row = format!("{what:?}, {hidden:?}, {route}, link: {link}");
                    let before = state(&sb, &col);
                    let got = go(&sb, &col);
                    let named =
                        matches!(&got, Err(SyncError::InTheWay { paths }) if *paths == ["sub"]);
                    if !named || state(&sb, &col) != before {
                        lost.push(format!("{row}: {got:?}"));
                        continue;
                    }
                    refused(go, &sb, &col, &["sub"]);
                    if link {
                        assert_eq!(text(sb.path(), "outside/f"), SECRET);
                    }
                }
            }
        }
    }
    assert!(lost.is_empty(), "{lost:#?}");
}

#[test]
fn my_file_in_the_place_of_a_submodule_in_a_submodule_is_refused() {
    for go in [pulled as Go, by_hand as Go] {
        for &link in FILE_OR_LINK {
            let sb = Sandbox::new();
            let col = checked_out_twice(&sb);
            hide_submodules(&sb, &col);
            fs::remove_dir_all(col.join("sub/in")).unwrap();
            put_mine(&sb, &col, "sub/in", link);
            refused(go, &sb, &col, &["sub/in"]);
        }
    }
}

#[test]
fn a_hidden_submodule_that_loses_nothing_does_not_stop_a_pull() {
    for go in [pulled as Go, by_hand as Go] {
        // Nothing there, as in a sparse checkout.
        for what in [
            Theirs::File,
            Theirs::NewCommit,
            Theirs::Folder,
            Theirs::Gone,
        ] {
            let sb = Sandbox::new();
            let col = with_hidden_sub(&sb, Hidden::Here);
            let sparse = ["sparse-checkout", "set", "--no-cone", "/*", "!/sub"];
            sb.git(&col, &sparse);
            let _ = fs::remove_dir(col.join("sub"));
            change_sub(&sb, what);
            go(&sb, &col).unwrap();
            assert_eq!(rev(&sb, &col, "HEAD"), rev(&sb, &col, "@{u}"), "{what:?}");
        }
        // Only its commit moves, so the folder stays with all that is in it.
        let sb = Sandbox::new();
        let col = with_hidden_sub(&sb, Hidden::Here);
        write(&col, "sub/work", SECRET);
        change_sub(&sb, Theirs::NewCommit);
        go(&sb, &col).unwrap();
        assert_eq!(text(&col, "sub/work"), SECRET);
        // Git leaves a file alone where the team only took the submodule away.
        let sb = Sandbox::new();
        let col = with_hidden_sub(&sb, Hidden::Here);
        fs::remove_dir(col.join("sub")).unwrap();
        write(&col, "sub", SECRET);
        change_sub(&sb, Theirs::Gone);
        go(&sb, &col).unwrap();
        assert_eq!(text(&col, "sub"), SECRET);
    }
}

#[test]
fn my_file_at_a_submodule_the_team_respells_is_refused() {
    for go in [pulled as Go, by_hand as Go] {
        let sb = Sandbox::new();
        let col = clone_with(&sb, &[]);
        if !ignores_case(&col) {
            return;
        }
        on_main(&sb, |seed| add_submodule(&sb, seed, "Sub", &"1".repeat(40)));
        sb.git(&col, &["pull", "-q", "--ff-only"]);
        hide_submodules(&sb, &col);
        fs::remove_dir(col.join("Sub")).unwrap();
        write(&col, "Sub", SECRET);
        theirs(&sb, &[("Sub", None), ("sub/x", Some("x\n"))]);
        refused(go, &sb, &col, &["sub"]);
    }
}

/// By hand, since an automatic pull stops at two such names by itself: git has `had`, and a
/// teammate adds `added`, which some disks take for the same file, after `deleted`. The pull goes
/// through on every disk.
fn respelled_by_the_team(had: &str, deleted: Option<&str>, added: &str) {
    let sb = Sandbox::new();
    let col = clone_with(&sb, &[(had, Some("base\n"))]);
    let mut files: Vec<_> = deleted.map(|name| (name, None)).into_iter().collect();
    files.push((added, Some("theirs\n")));
    let tip = theirs(&sb, &files);
    by_hand(&sb, &col).unwrap();
    assert_eq!(rev(&sb, &col, "HEAD"), tip);
    assert_eq!(text(&col, added), "theirs\n");
}

#[test]
fn a_second_name_for_a_tracked_file_is_not_mine() {
    let sb = Sandbox::new();
    let col = clone_with(&sb, &[("Foo.own", Some("base\n"))]);
    if ignores_case(&col) {
        assert!(col.join("foo.own").exists(), "one file for the disk");
    }
    respelled_by_the_team("Foo.own", None, "foo.own");
}

// Only the disk knows whether both ways to write the accent are one name: on NTFS, which ignores
// case, they are two.
#[test]
fn a_tracked_file_whose_accent_the_team_writes_otherwise_is_not_mine() {
    let had = "caf\u{e9}.own";
    respelled_by_the_team(had, Some(had), "cafe\u{301}.own");
}

#[cfg(unix)]
#[test]
fn my_link_in_the_place_of_a_folder_above_a_hidden_submodule_is_refused() {
    for go in [pulled as Go, by_hand as Go] {
        for file in [false, true] {
            let sb = Sandbox::new();
            let col = clone_with(&sb, &[]);
            let at = "p.own/sub";
            on_main(&sb, |seed| add_submodule(&sb, seed, at, &"1".repeat(40)));
            sb.git(&col, &["pull", "-q", "--ff-only"]);
            hide_submodules(&sb, &col);
            fs::remove_dir_all(col.join("p.own")).unwrap();
            put_mine(&sb, &col, "p.own", true);
            on_main(&sb, |seed| {
                if file {
                    let entry = format!("100644,{},{at}", rev(&sb, seed, "HEAD:a.txt"));
                    sb.git(seed, &["update-index", "--force-remove", at]);
                    sb.git(seed, &["update-index", "--add", "--cacheinfo", &entry]);
                } else {
                    add_submodule(&sb, seed, at, &"2".repeat(40));
                }
            });
            refused(go, &sb, &col, &["p.own"]);
            assert_eq!(text(sb.path(), "outside/f"), SECRET);
        }
    }
}

/// Moves the teammate's commit to the branch `topic`, here or only on the remote, and gives its
/// row in the list. With `link` the branch has a link where `sub` was.
fn topic_row(sb: &Sandbox, col: &Path, remote: bool, link: bool) -> Branch {
    if link {
        on_main(sb, |seed| {
            let entry = format!("120000,{},sub", rev(sb, seed, "HEAD:a.txt"));
            sb.git(seed, &["update-index", "--cacheinfo", &entry]);
        });
    }
    let origin = sb.path().join("origin.git");
    sb.git(&origin, &["branch", "-q", "topic", "main"]);
    sb.git(col, &["fetch", "-q", "origin"]);
    if !remote {
        sb.git(
            col,
            &["branch", "-q", "--no-track", "topic", "origin/topic"],
        );
    }
    let rows = branches(col, &sb.options()).unwrap();
    let mut rows = rows
        .into_iter()
        .filter(|row| match (&row.local, &row.upstream) {
            (Some(local), _) => !remote && local == "topic",
            (None, Some(upstream)) => remote && upstream.name == "topic",
            _ => false,
        });
    rows.next().unwrap()
}

/// The branches and their settings, the index and the files.
fn all_of(sb: &Sandbox, col: &Path) -> impl PartialEq + use<> {
    (state(sb, col), text(col, ".git/config"))
}

#[cfg(unix)]
#[test]
fn a_switch_keeps_my_files_in_the_folder_of_a_submodule() {
    // My file, whether it stands in the place of a submodule in `sub`, whether it is a link.
    let rows = [
        ("sub/w.log", false, false),
        ("sub/new", false, false),
        ("sub/.DS_Store", false, false),
        ("sub/in", true, false),
        ("sub/in", true, true),
    ];
    let mut lost = Vec::new();
    for (mine, nested, link) in rows {
        for (remote, to_link) in [(false, false), (true, false), (false, true)] {
            let sb = Sandbox::new();
            let col = match nested {
                true => checked_out_twice(&sb),
                false => checked_out(&sb, false),
            };
            // An ignored file is never shown; the others only while submodules are hidden.
            if mine != "sub/w.log" {
                hide_submodules(&sb, &col);
            }
            if nested {
                fs::remove_dir_all(col.join(mine)).unwrap();
            }
            put_mine(&sb, &col, mine, link);
            let row = topic_row(&sb, &col, remote, to_link);
            let before = all_of(&sb, &col);
            let got = switch_branch(&col, &row, &sb.options());
            let told =
                matches!(&got, Err(SwitchError::WouldOverwrite { paths }) if *paths == [mine]);
            if !told || all_of(&sb, &col) != before {
                lost.push(format!(
                    "{mine}, link: {link}, remote: {remote}, to a link: {to_link}: {got:?}"
                ));
            } else if link {
                assert_eq!(text(sb.path(), "outside/f"), SECRET);
            }
        }
    }
    assert!(lost.is_empty(), "{lost:#?}");
}

#[test]
fn a_clean_submodule_does_not_stop_a_switch() {
    for remote in [false, true] {
        for nested in [false, true] {
            let sb = Sandbox::new();
            let col = match nested {
                true => checked_out_twice(&sb),
                false => checked_out(&sb, false),
            };
            let row = topic_row(&sb, &col, remote, false);
            switch_branch(&col, &row, &sb.options()).unwrap();
            assert_eq!(text(&col, "sub"), "a\n", "nested: {nested}");
            assert!(clean(&sb, &col));
        }
    }
}

#[cfg(unix)]
#[test]
fn a_failed_look_into_a_submodule_refuses_the_switch() {
    for remote in [false, true] {
        let sb = Sandbox::new();
        let col = checked_out(&sb, false);
        let row = topic_row(&sb, &col, remote, false);
        let before = all_of(&sb, &col);
        let fail = "echo broken >&2; exit 1";
        let (opts, _) = crate::git_sync::wrapped(&sb, "fail", "ls-files -v", fail, "");
        let got = switch_branch(&col, &row, &opts);
        assert!(
            matches!(&got, Err(SwitchError::Failed { stderr }) if stderr.contains("broken")),
            "{got:?}"
        );
        assert!(all_of(&sb, &col) == before);
    }
}

/// How a switch reaches `topic`: a branch here, one only on the remote, or one here that the
/// remote's branch would be set to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Route {
    Local,
    Remote,
    Upstream,
}

pub(super) const ROUTES: [Route; 3] = [Route::Local, Route::Remote, Route::Upstream];

/// A switch to the teammate's last commit, as the branch `topic`.
pub(super) fn to_topic(
    sb: &Sandbox,
    col: &Path,
    route: Route,
) -> impl Fn() -> Result<Switched, SwitchError> {
    let row = topic_row(sb, col, route == Route::Remote, false);
    let remote = remote_branches(col, &sb.options()).unwrap();
    let remote = remote.into_iter().find(|branch| branch.name == "topic");
    let (col, opts) = (col.to_path_buf(), sb.options());
    move || match route {
        Route::Upstream => switch_to_remote(&col, remote.as_ref().unwrap(), &opts),
        _ => switch_branch(&col, &row, &opts),
    }
}

/// A clone with a submodule at `at`, checked out, that tracks `s.txt` and `x/t.txt` and ignores
/// `*.log`, while a teammate put a file at `file` in its place.
fn sub_replaced(sb: &Sandbox, at: &str, file: &str) -> PathBuf {
    let lib = sb.repo("lib");
    write(&lib, "s.txt", "s\n");
    write(&lib, "x/t.txt", "t\n");
    write(&lib, ".gitignore", "*.log\n");
    sb.commit_all(&lib, "lib");
    let col = clone_with(sb, &[]);
    let commit = rev(sb, &lib, "HEAD");
    on_main(sb, |seed| add_submodule(sb, seed, at, &commit));
    sb.git(&col, &["pull", "-q", "--ff-only"]);
    let apart = format!("--separate-git-dir={}", sb.path().join("sub.git").display());
    sb.git(&col, &["clone", "-q", &apart, lib.to_str().unwrap(), at]);
    on_main(sb, |seed| {
        let entry = format!("100644,{},{file}", rev(sb, seed, "HEAD:a.txt"));
        sb.git(seed, &["update-index", "--force-remove", at]);
        sb.git(seed, &["update-index", "--add", "--cacheinfo", &entry]);
    });
    assert!(clean(sb, &col));
    col
}

#[test]
fn a_switch_keeps_my_files_around_a_submodule() {
    // Where the submodule is, the file that replaces it, my file, whether submodules are hidden.
    let rows = [
        ("d/sub", "d", "d/sub/w.log", false),
        ("d/sub", "d", "d/sub/new", true),
        ("d/sub", "d", "d/sub/s.txt", true),
        ("d/sub", "d", "d/sub", true),
    ];
    let mut lost = Vec::new();
    for (at, file, mine, hidden) in rows {
        for route in ROUTES {
            let sb = Sandbox::new();
            let col = sub_replaced(&sb, at, file);
            if hidden {
                hide_submodules(&sb, &col);
            }
            if mine == at {
                fs::remove_dir_all(col.join(at)).unwrap();
            }
            write(&col, mine, SECRET);
            let go = to_topic(&sb, &col, route);
            let before = all_of(&sb, &col);
            let got = go();
            let told =
                matches!(&got, Err(SwitchError::WouldOverwrite { paths }) if *paths == [mine]);
            if !told || all_of(&sb, &col) != before {
                lost.push(format!("{mine}, {file}, {route:?}: {got:?}"));
            }
        }
    }
    assert!(lost.is_empty(), "{lost:#?}");
}

// Git takes the submodule's folder away without a word about the file that its rules ignore.
#[cfg(unix)]
#[test]
fn a_file_saved_while_a_switch_is_checked_is_kept() {
    for remote in [false, true] {
        let sb = Sandbox::new();
        let col = sub_replaced(&sb, "d/sub", "d");
        let row = topic_row(&sb, &col, remote, false);
        let mine = col.join("d/sub/w.log");
        let save = format!("printf '%s' '{SECRET}' > '{}'", mine.display());
        let (opts, _) = crate::git_sync::wrapped(&sb, "save", "checkout-index", &save, ":");
        let got = switch_branch(&col, &row, &opts);
        assert!(
            matches!(&got, Err(SwitchError::WouldOverwrite { paths }) if *paths == ["d/sub/w.log"]),
            "{got:?}"
        );
        assert_eq!(fs::read_to_string(&mine).unwrap(), SECRET);
        assert!(!marked(&sb, &col));
    }
}

#[test]
fn a_switch_names_every_file_in_its_way_at_once() {
    for route in ROUTES {
        let sb = Sandbox::new();
        let col = sub_replaced(&sb, "d/sub", "d");
        on_main(&sb, |seed| {
            let blob = rev(&sb, seed, "HEAD:a.txt");
            for file in [".env", "ig"] {
                let entry = format!("100644,{blob},{file}");
                sb.git(seed, &["update-index", "--add", "--cacheinfo", &entry]);
            }
        });
        // The same content as the team's, which only a pull lets pass.
        write(&col, ".env", "a\n");
        write(&col, "ig/mine", SECRET);
        write(&col, "d/sub/w.log", SECRET);
        let go = to_topic(&sb, &col, route);
        let before = all_of(&sb, &col);
        let got = go();
        assert!(
            matches!(&got, Err(SwitchError::WouldOverwrite { paths })
                if *paths == ["d/sub/w.log", "ig/mine", ".env"]),
            "{route:?}: {got:?}"
        );
        assert!(all_of(&sb, &col) == before);
    }
}

#[test]
fn a_switch_that_loses_nothing_goes_through() {
    for route in ROUTES {
        // A clean submodule, with a file in the place of a folder above.
        {
            let (at, file) = ("d/sub", "d");
            let sb = Sandbox::new();
            let col = sub_replaced(&sb, at, file);
            to_topic(&sb, &col, route)().unwrap();
            assert_eq!(text(&col, file), "a\n");
        }

        let sb = Sandbox::new();
        let base = [
            ("Case.yml", Some("case\n")),
            ("d/a.yml", Some("a\n")),
            ("f", Some("f\n")),
        ];
        let col = clone_with(&sb, &base);
        theirs(
            &sb,
            &[
                ("Case.yml", None),
                ("case.yml", Some("case\n")),
                ("d/a.yml", None),
                ("d", Some("file\n")),
                ("f", None),
                ("f/b.yml", Some("b\n")),
            ],
        );
        let go = to_topic(&sb, &col, route);
        go().unwrap();
        for (rel, now) in [("case.yml", "case\n"), ("d", "file\n"), ("f/b.yml", "b\n")] {
            assert_eq!(text(&col, rel), now);
        }
        assert!(clean(&sb, &col));
    }
}

#[cfg(unix)]
#[test]
fn a_switch_never_walks_an_ignored_folder_that_the_branch_leaves_alone() {
    use std::os::unix::fs::PermissionsExt as _;
    for route in ROUTES {
        let sb = Sandbox::new();
        let col = clone_with(&sb, &[("p/a.yml", Some("a\n"))]);
        write(&col, "p/ig/deep/mine", SECRET);
        teammate(&sb, &[("p/b.yml", Some("b\n")), ("x.yml", Some("x\n"))]);
        let go = to_topic(&sb, &col, route);
        let deep = col.join("p/ig/deep");
        let mode = |mode| fs::set_permissions(&deep, fs::Permissions::from_mode(mode)).unwrap();
        mode(0o000);
        // Root reads every folder, so a walk would not be noticed.
        if fs::read_dir(&deep).is_ok() {
            return;
        }
        let got = go();
        mode(0o755);
        got.unwrap();
        assert_eq!(text(&col, "p/b.yml"), "b\n");
        assert_eq!(text(&col, "p/ig/deep/mine"), SECRET);
    }
}

#[test]
fn an_older_reason_to_refuse_a_switch_comes_before_my_file() {
    for route in ROUTES {
        for reason in ["change", "HEAD.lock", "index.lock", "gone"] {
            let sb = Sandbox::new();
            let col = sub_replaced(&sb, "d/sub", "d");
            write(&col, "d/sub/w.log", SECRET);
            let go = to_topic(&sb, &col, route);
            match reason {
                "change" => write(&col, "a.txt", "changed\n"),
                "gone" if route == Route::Local => {
                    sb.git(&col, &["branch", "-q", "-D", "topic"]);
                }
                "gone" => {
                    let topic = "refs/remotes/origin/topic";
                    sb.git(&col, &["update-ref", "-d", topic]);
                }
                lock => write(&col, &format!(".git/{lock}"), ""),
            }
            let before = all_of(&sb, &col);
            let got = go();
            let right = match reason {
                "change" => matches!(got, Err(SwitchError::Dirty)),
                "gone" => matches!(got, Err(SwitchError::Failed { .. })),
                _ => matches!(got, Err(SwitchError::Busy { .. })),
            };
            assert!(right, "{route:?}, {reason}: {got:?}");
            assert!(
                got.is_err() && all_of(&sb, &col) == before,
                "{route:?}, {reason}"
            );
        }
    }
}

#[test]
fn my_file_outside_a_sparse_checkout_stops_a_switch() {
    for route in ROUTES {
        let sb = Sandbox::new();
        let col = clone_with(&sb, &[]);
        let sparse = ["sparse-checkout", "set", "--no-cone", "/*", "!/out"];
        sb.git(&col, &sparse);
        write(&col, "out/f.own", SECRET);
        teammate(
            &sb,
            &[("out/f.own", Some("theirs\n")), ("x.txt", Some("x\n"))],
        );
        let go = to_topic(&sb, &col, route);
        let before = all_of(&sb, &col);
        let got = go();
        assert!(
            matches!(&got, Err(SwitchError::WouldOverwrite { paths }) if *paths == ["out/f.own"]),
            "{route:?}: {got:?}"
        );
        assert!(all_of(&sb, &col) == before);

        // Nothing is there, so there is nothing to lose.
        fs::remove_dir_all(col.join("out")).unwrap();
        go().unwrap();
        assert_eq!(text(&col, "x.txt"), "x\n");
        assert!(!col.join("out").exists() && clean(&sb, &col));
    }
}
