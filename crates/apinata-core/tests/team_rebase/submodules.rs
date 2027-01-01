//! Submodules whose folder is at another commit than the branch has: who moved, what a commit of
//! everything takes, and what goes on beside them.

use super::*;
use crate::git_support::SCRUBBED;

use std::io::Write as _;
use std::process::{Command, Output, Stdio};

const ALLOW: &str = "protocol.file.allow=always";

/// A clone with the submodule `rel`, whose folder and branch are both at the second of the four
/// commits returned. Its log shows a change 8000 seconds ago.
pub fn shared_submodule(sb: &Sandbox, rel: &str) -> (PathBuf, Vec<String>) {
    let (lib, ids) = sb.lib(4);
    let col = base_with(sb, &[]);
    let seed = sb.path().join("seed");
    sb.git(&seed, &["switch", "-q", "main"]);
    let add = [
        "-c",
        ALLOW,
        "submodule",
        "add",
        "-q",
        lib.to_str().unwrap(),
        rel,
    ];
    sb.git(&seed, &add);
    sb.git(&seed.join(rel), &["checkout", "-q", &ids[1]]);
    sb.commit_all(&seed, "add a submodule");
    sb.git(&seed, &["push", "-q", "origin", "main"]);
    sb.git_ago(9000, &col, &["pull", "-q", "--ff-only"]);
    sb.git_ago(
        8000,
        &col,
        &["-c", ALLOW, "submodule", "update", "-q", "--init"],
    );
    assert!(clean(sb, &col));
    (col, ids)
}

/// A teammate moves the submodule `rel` to the commit `to` and pushes that.
pub fn team_moves(sb: &Sandbox, rel: &str, to: &str) {
    let seed = sb.path().join("seed");
    sb.git(&seed, &["switch", "-q", "main"]);
    sb.git(&seed, &["pull", "-q", "--ff-only", "origin", "main"]);
    sb.git(&seed.join(rel), &["checkout", "-q", to]);
    sb.commit_all(&seed, "move the submodule");
    sb.git(&seed, &["push", "-q", "origin", "main"]);
}

fn checkout(sb: &Sandbox, ago: u64, sub: &Path, to: &str) {
    sb.git_ago(ago, sub, &["checkout", "-q", to]);
}

/// Git with `input` on its stdin.
fn fed(sb: &Sandbox, cwd: &Path, args: &[&str], input: &str) -> Output {
    let mut cmd = Command::new("git");
    cmd.args(args).current_dir(cwd).envs(sb.env());
    for name in SCRUBBED {
        cmd.env_remove(name);
    }
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd.spawn().unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

const DIFFER: [&str; 15] = [
    "--literal-pathspecs",
    "diff-files",
    "--raw",
    "-z",
    "-p",
    "--full-index",
    "--submodule=short",
    "--no-ext-diff",
    "--no-textconv",
    "--no-color",
    "--no-renames",
    "--no-abbrev",
    "--ignore-submodules=dirty",
    "--",
    "sub",
];

/// Git names a submodule at another commit, a deleted one and one replaced by a file, whatever the
/// settings hide, and not one that only has edits inside. The patch has the folder's commit.
#[test]
fn git_lists_the_submodules_that_differ() {
    let sb = Sandbox::new();
    let (col, ids) = shared_submodule(&sb, "sub");
    let none = "0".repeat(40);
    write(&col, "sub/new.yml", "n\n");
    assert_eq!(sb.git(&col, &DIFFER), "");
    assert_eq!(sb.git(&col, &["status", "--porcelain"]), " M sub\n");
    sb.git(&col, &["config", "submodule.sub.ignore", "all"]);
    checkout(&sb, 5000, &col.join("sub"), &ids[2]);
    // The list, and the lines of the patch that tell where a submodule is.
    let differ = || {
        let got = sb.git(&col, &DIFFER);
        let (list, patch) = got.split_once("\0\0").unwrap();
        let told = |line: &&str| line.starts_with("index ") && line.ends_with(" 160000");
        let told: Vec<String> = patch.lines().filter(told).map(str::to_owned).collect();
        (list.to_owned(), told)
    };
    let list = |mode: &str, letter: &str| format!(":160000 {mode} {} {none} {letter}\0sub", ids[1]);
    let at = format!("index {}..{} 160000", ids[1], ids[2]);
    assert_eq!(differ(), (list("160000", "M"), vec![at]));
    assert_eq!(sb.git(&col, &["ls-files", "-z", "-m"]), "sub\0");
    fs::remove_dir_all(col.join("sub")).unwrap();
    assert_eq!(differ(), (list("000000", "D"), vec![]));
    write(&col, "sub", "index 1..2 160000\n");
    assert_eq!(differ(), (list("100644", "T"), vec![]));
}

/// The log of a submodule is read through its `.git` file, newest first, with plain seconds.
#[test]
fn git_prints_a_log_with_ids_and_seconds() {
    let sb = Sandbox::new();
    let (col, ids) = shared_submodule(&sb, "sub");
    checkout(&sb, 5000, &col.join("sub"), &ids[2]);
    let log = |sub: bool| {
        let args = [
            "log",
            "-g",
            "--no-show-signature",
            "--date=unix",
            "--format=%H %gd",
            "HEAD",
            "--",
        ];
        match sub {
            true => sb.git(&col, &[&["--git-dir=sub/.git"][..], &args].concat()),
            false => sb.git(&col, &args),
        }
    };
    let entries = |text: &str| -> Vec<(String, u64)> {
        let entry = |line: &str| {
            let (id, at) = line.split_once(" HEAD@{").unwrap();
            (
                id.to_owned(),
                at.strip_suffix('}').unwrap().parse().unwrap(),
            )
        };
        text.lines().map(entry).collect()
    };
    let own = entries(&log(true));
    assert_eq!(own[0].0, ids[2]);
    assert_eq!(own[1].0, ids[1]);
    assert_eq!(own[0].1 - own[1].1, 3000);
    let branch = entries(&log(false));
    assert_eq!(branch[0].0, rev(&sb, &col, "HEAD"));
    assert_eq!(own[1].1 - branch[0].1, 1000);
}

/// One call gives what many trees have at a path, taken literally.
#[test]
fn git_compares_many_trees_with_the_empty_one() {
    let sb = Sandbox::new();
    let (col, ids) = shared_submodule(&sb, "a [b]");
    // As a pattern the submodule's name would match this one too.
    write(&col, "a b", "x\n");
    sb.git(&col, &["add", "a b"]);
    sb.git(&col, &["commit", "-q", "--amend", "--no-edit"]);
    let empty = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
    let trees = [
        rev(&sb, &col, "HEAD^{tree}"),
        rev(&sb, &col, "HEAD^^{tree}"),
    ];
    let input: String = trees
        .iter()
        .map(|tree| format!("{empty} {tree}\n"))
        .collect();
    let args = [
        "--literal-pathspecs",
        "diff-tree",
        "--stdin",
        "-r",
        "-z",
        "--raw",
        "--no-abbrev",
        "--no-renames",
        "--ignore-submodules=none",
        "--",
        "a [b]",
    ];
    let out = fed(&sb, &col, &args, &input);
    assert!(out.status.success(), "{out:?}");
    let none = "0".repeat(40);
    // A tree without the path may have its line of ids or none.
    let first = format!(
        "{empty} {}\n:000000 160000 {none} {} A\0a [b]\0",
        trees[0], ids[1]
    );
    let got = String::from_utf8(out.stdout).unwrap();
    let rest = got
        .strip_prefix(&first)
        .unwrap_or_else(|| panic!("{got:?}"));
    assert!(
        rest.is_empty() || rest == format!("{empty} {}\n", trees[1]),
        "{rest:?}"
    );
}

/// Tags tell an untracked name from a line of the index.
#[test]
fn git_tags_the_lines_of_a_mixed_list() {
    let sb = Sandbox::new();
    let (col, ids) = shared_submodule(&sb, "sub");
    write(&col, "new.yml", "n\n");
    sb.git(&col, &["init", "-q", "own"]);
    let args = ["ls-files", "-z", "-t", "-s", "-o", "--exclude-standard"];
    let got = sb.git(&col, &args);
    let lines: Vec<&str> = got.split_terminator('\0').collect();
    assert!(
        lines.contains(&"? new.yml") && lines.contains(&"? own/"),
        "{lines:?}"
    );
    assert!(
        lines.contains(&format!("H 160000 {} 0\tsub", ids[1]).as_str()),
        "{lines:?}"
    );
}

/// An exclusion keeps a submodule out of `add -A`, and a move passes over its folder.
#[test]
fn git_leaves_an_excluded_submodule_and_moves_past_it() {
    let sb = Sandbox::new();
    let (col, ids) = shared_submodule(&sb, "sub");
    for (at, how) in [
        (2, &["merge", "-q", "--ff-only"][..]),
        (3, &["reset", "-q", "--keep"]),
    ] {
        team_moves(&sb, "sub", &ids[at]);
        sb.git(&col, &["fetch", "-q"]);
        sb.git_ago(5000, &col, &[how, &["origin/main"]].concat());
        assert_eq!(rev(&sb, &col, "HEAD:sub"), ids[at]);
        assert_eq!(rev(&sb, &col.join("sub"), "HEAD"), ids[1]);
    }
    write(&col, "new.yml", "n\n");
    let add = [
        "--literal-pathspecs",
        "--no-literal-pathspecs",
        "add",
        "-A",
        "--pathspec-from-file=-",
        "--pathspec-file-nul",
    ];
    let out = fed(&sb, &col, &add, ":/\0:(exclude,top,literal)sub\0");
    assert!(out.status.success(), "{out:?}");
    let staged = [
        "diff",
        "--cached",
        "--name-only",
        "--ignore-submodules=none",
    ];
    assert_eq!(sb.git(&col, &staged), "new.yml\n");
}

/// Git says whether one commit has another, and where a submodule's repository is.
#[test]
fn git_answers_about_a_submodules_repository() {
    let sb = Sandbox::new();
    let (col, ids) = shared_submodule(&sb, "sub");
    checkout(&sb, 5000, &col.join("sub"), &ids[2]);
    let missing = "1".repeat(40);
    for (id, has) in [
        (&ids[1], true),
        (&ids[2], true),
        (&ids[3], false),
        (&missing, false),
    ] {
        let args = [
            "--git-dir=sub/.git",
            "merge-base",
            "--is-ancestor",
            id,
            "HEAD",
        ];
        assert_eq!(fed(&sb, &col, &args, "").status.success(), has, "{id}");
    }
    let dir = |args: &[&str]| fs::canonicalize(sb.git(&col, args).trim_end()).unwrap();
    let top = dir(&["rev-parse", "--absolute-git-dir"]);
    let sub = dir(&["--git-dir=sub/.git", "rev-parse", "--absolute-git-dir"]);
    assert!(sub.starts_with(top.join("modules")), "{sub:?}");
    assert!(col.join("sub/.git").is_file());
}
