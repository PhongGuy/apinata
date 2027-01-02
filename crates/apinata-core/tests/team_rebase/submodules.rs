//! Submodules whose folder is at another commit than the branch has: who moved, what a commit of
//! everything takes, and what goes on beside them.

use super::half_done::{marked, snapshot, text};
use super::nested::empty;
use super::own_files::{add_submodule, on_main};
use super::*;
use crate::git_support::SCRUBBED;
#[cfg(unix)]
use crate::git_sync::{logged, wrapped};

use std::io::Write as _;
use std::process::{Command, Output, Stdio};

use apinata_core::{
    GitOptions, SubmoduleNotes, SwitchError, branches, commit_all, is_dirty, squash_unpushed,
    stage, switch_branch,
};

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

type Pull = fn(&Sandbox, &Path, &GitOptions);

/// Every way the app pulls.
const PULLS: [Pull; 3] = [
    |sb, col, opts| {
        rebase_pull(col, &sb.path().join("copies"), &CancelFlag::new(), opts).unwrap();
    },
    |_, col, opts| {
        apinata_core::pull(col, &CancelFlag::new(), opts).unwrap();
    },
    |sb, col, opts| {
        let copies = sb.path().join("copies");
        squash_unpushed(col, "m", &copies, &CancelFlag::new(), opts).unwrap();
    },
];

/// Saves a new file and commits everything.
fn save(sb: &Sandbox, ago: u64, top: &Path) {
    let name = format!("mine-{ago}.yml");
    write(top, &name, "m\n");
    let made = commit_all(top, "m", &sb.options_ago(ago)).unwrap();
    assert!(made.is_some());
    assert!(!rev(sb, top, &format!("HEAD:{name}")).is_empty());
}

fn pull_by_hand(sb: &Sandbox, ago: u64, col: &Path) {
    // Git also fetches a submodule whose new commit isn't here yet.
    sb.git_ago(ago, col, &["-c", ALLOW, "pull", "-q", "--ff-only"]);
}

#[test]
fn a_commit_after_a_pull_keeps_the_teams_submodule() {
    for hidden in [false, true] {
        for pull in PULLS {
            let sb = Sandbox::new();
            let (col, ids) = shared_submodule(&sb, "sub");
            if hidden {
                sb.git(&col, &["config", "submodule.sub.ignore", "all"]);
            }
            team_moves(&sb, "sub", &ids[2]);
            pull(&sb, &col, &sb.options_ago(6000));
            save(&sb, 5000, &col);
            assert_eq!(rev(&sb, &col, "HEAD:sub"), ids[2]);
            assert_eq!(
                rev(&sb, &col.join("sub"), "HEAD"),
                ids[1],
                "the folder is mine"
            );
            // With nothing else to commit there is no commit.
            assert!(
                commit_all(&col, "m", &sb.options_ago(4900))
                    .unwrap()
                    .is_none()
            );
            // What only touches the log is no move.
            sb.git_ago(4800, &col.join("sub"), &["reset", "-q", "--hard", "HEAD"]);
            save(&sb, 4700, &col);
            assert_eq!(rev(&sb, &col, "HEAD:sub"), ids[2]);
        }
    }
}

#[test]
fn a_submodule_i_moved_is_still_committed() {
    for hidden in [false, true] {
        let sb = Sandbox::new();
        let (col, ids) = shared_submodule(&sb, "sub");
        let sub = col.join("sub");
        if hidden {
            sb.git(&col, &["config", "submodule.sub.ignore", "all"]);
        }
        team_moves(&sb, "sub", &ids[2]);
        pull_by_hand(&sb, 7000, &col);
        // Past the team's commit, back to it, and back to where the folder was before.
        for (ago, to) in [(6000, &ids[3]), (5000, &ids[2]), (4000, &ids[1])] {
            checkout(&sb, ago, &sub, to);
            save(&sb, ago - 100, &col);
            assert_eq!(rev(&sb, &col, "HEAD:sub"), *to);
        }
    }
}

#[test]
fn my_own_commit_in_a_submodule_left_behind_is_committed() {
    let sb = Sandbox::new();
    let (col, ids) = shared_submodule(&sb, "sub");
    team_moves(&sb, "sub", &ids[2]);
    pull_by_hand(&sb, 6000, &col);
    write(&col, "sub/s.yml", "mine\n");
    sb.git_ago(
        5000,
        &col.join("sub"),
        &["commit", "-q", "-a", "-m", "mine"],
    );
    save(&sb, 4000, &col);
    assert_eq!(
        rev(&sb, &col, "HEAD:sub"),
        rev(&sb, &col.join("sub"), "HEAD")
    );
}

#[test]
fn a_submodule_i_deleted_or_replaced_is_committed_so() {
    for replaced in [false, true] {
        let sb = Sandbox::new();
        let (col, _) = shared_submodule(&sb, "sub");
        fs::remove_dir_all(col.join("sub")).unwrap();
        if replaced {
            write(&col, "sub", "a file\n");
        }
        save(&sb, 5000, &col);
        let entry = sb.git(&col, &["ls-tree", "HEAD", "sub"]);
        assert!(
            if replaced {
                entry.starts_with("100644 ")
            } else {
                entry.is_empty()
            },
            "{entry}"
        );
    }
}

/// The team sets my committed move back. The folder is then at a commit the branch had since.
#[test]
fn a_teammates_revert_of_my_move_stays() {
    let sb = Sandbox::new();
    let (col, ids) = shared_submodule(&sb, "sub");
    checkout(&sb, 7000, &col.join("sub"), &ids[2]);
    save(&sb, 6900, &col);
    assert_eq!(rev(&sb, &col, "HEAD:sub"), ids[2]);
    sb.git(&col, &["push", "-q"]);
    team_moves(&sb, "sub", &ids[1]);
    pull_by_hand(&sb, 6000, &col);
    save(&sb, 5000, &col);
    assert_eq!(rev(&sb, &col, "HEAD:sub"), ids[1]);
}

/// Both moved it. Which one is meant isn't clear, so the team's stays. So does it when the pull and
/// my move share a second.
#[test]
fn an_unclear_move_is_left_out() {
    for (moved, pulled) in [(7000, 6000), (6000, 6000)] {
        let sb = Sandbox::new();
        let (col, ids) = shared_submodule(&sb, "sub");
        team_moves(&sb, "sub", &ids[2]);
        if moved > pulled {
            checkout(&sb, moved, &col.join("sub"), &ids[3]);
            pull_by_hand(&sb, pulled, &col);
        } else {
            pull_by_hand(&sb, pulled, &col);
            checkout(&sb, moved, &col.join("sub"), &ids[3]);
        }
        save(&sb, 5000, &col);
        assert_eq!(rev(&sb, &col, "HEAD:sub"), ids[2]);
    }
}

#[test]
fn without_a_log_nothing_is_guessed() {
    let sb = Sandbox::new();
    let (col, ids) = shared_submodule(&sb, "sub");
    sb.git(&col, &["config", "core.logAllRefUpdates", "false"]);
    fs::remove_dir_all(col.join(".git/logs")).unwrap();
    checkout(&sb, 6000, &col.join("sub"), &ids[2]);
    save(&sb, 5000, &col);
    assert_eq!(rev(&sb, &col, "HEAD:sub"), ids[1]);
}

/// Another branch has another commit, also in a linked worktree, which has a log of its own.
#[test]
fn a_switch_moves_past_a_submodule_and_back() {
    let sb = Sandbox::new();
    let (col, ids) = shared_submodule(&sb, "sub");
    sb.git(&col, &["branch", "-q", "old"]);
    team_moves(&sb, "sub", &ids[2]);
    pull_by_hand(&sb, 7000, &col);
    checkout(&sb, 6000, &col.join("sub"), &ids[3]);
    sb.git_ago(5000, &col, &["switch", "-q", "old"]);
    save(&sb, 4900, &col);
    assert_eq!(rev(&sb, &col, "HEAD:sub"), ids[1], "not where I moved it");
    sb.git_ago(4000, &col, &["switch", "-q", "main"]);
    save(&sb, 3900, &col);
    assert_eq!(rev(&sb, &col, "HEAD:sub"), ids[3], "where I moved it");

    let other = sb.path().join("other");
    let add = [
        "worktree",
        "add",
        "-q",
        "-b",
        "other",
        other.to_str().unwrap(),
        "origin/main",
    ];
    sb.git_ago(3000, &col, &add);
    sb.git_ago(
        2900,
        &other,
        &["-c", ALLOW, "submodule", "update", "-q", "--init"],
    );
    sb.git_ago(2800, &other, &["reset", "-q", "--keep", "old"]);
    save(&sb, 2700, &other);
    assert_eq!(rev(&sb, &other, "HEAD:sub"), ids[1]);
}

/// The index has the team's commit during a merge, and HEAD still the old one.
#[test]
fn an_open_merge_keeps_the_teams_submodule() {
    let sb = Sandbox::new();
    let (col, ids) = shared_submodule(&sb, "sub");
    save(&sb, 7000, &col);
    team_moves(&sb, "sub", &ids[2]);
    sb.git(&col, &["fetch", "-q"]);
    let merge = ["merge", "-q", "--no-commit", "--no-ff", "origin/main"];
    sb.git_ago(6000, &col, &merge);
    save(&sb, 5000, &col);
    assert_eq!(rev(&sb, &col, "HEAD:sub"), ids[2]);
}

/// A rename stages the team's commit under a name that the branch never had. The folder was cloned
/// at that commit, so only the old name tells that the person didn't add it.
#[test]
fn a_submodule_left_behind_and_renamed_keeps_the_teams_commit() {
    let sb = Sandbox::new();
    let (col, ids) = shared_submodule(&sb, "sub");
    team_moves(&sb, "sub", &ids[3]);
    pull_by_hand(&sb, 6000, &col);
    sb.git(&col, &["mv", "sub", "renamed"]);
    save(&sb, 5000, &col);
    assert_eq!(rev(&sb, &col, "HEAD:renamed"), ids[3]);
    assert_eq!(rev(&sb, &col.join("renamed"), "HEAD"), ids[1]);
}

/// What its old name had tells that I moved it. With two that it may have been, nothing does.
#[test]
fn a_submodule_i_moved_and_renamed_is_committed_if_its_old_name_is_clear() {
    for clear in [true, false] {
        let sb = Sandbox::new();
        let (col, ids) = shared_submodule(&sb, "sub");
        let lib = sb.path().join("lib");
        let add = [
            "-c",
            ALLOW,
            "submodule",
            "add",
            "-q",
            lib.to_str().unwrap(),
            "two",
        ];
        sb.git_ago(7500, &col, &add);
        // Only at the same commit can it be taken for the other.
        checkout(&sb, 7400, &col.join("two"), &ids[if clear { 0 } else { 1 }]);
        sb.git_ago(7000, &col, &["commit", "-q", "-a", "-m", "another"]);
        checkout(&sb, 6000, &col.join("sub"), &ids[2]);
        sb.git(&col, &["mv", "sub", "renamed"]);
        sb.git(&col, &["rm", "-q", "-f", "two"]);
        save(&sb, 5000, &col);
        let want = &ids[if clear { 2 } else { 1 }];
        assert_eq!(rev(&sb, &col, "HEAD:renamed"), *want, "clear: {clear}");
    }
}

/// Its old name is in the index again, but as another submodule at another commit. The folder was
/// cloned at the team's commit, as above.
#[test]
fn a_renamed_submodule_keeps_the_teams_commit_when_another_takes_its_name() {
    let sb = Sandbox::new();
    let (col, ids) = shared_submodule(&sb, "sub");
    team_moves(&sb, "sub", &ids[3]);
    pull_by_hand(&sb, 6000, &col);
    sb.git(&col, &["mv", "sub", "old"]);
    let lib = sb.path().join("lib");
    let add = ["-c", ALLOW, "submodule", "add", "-q", "--name", "fork"];
    sb.git_ago(
        5500,
        &col,
        &[&add[..], &[lib.to_str().unwrap(), "sub"]].concat(),
    );
    checkout(&sb, 5400, &col.join("sub"), &ids[0]);
    sb.git(&col, &["add", "sub"]);
    save(&sb, 5000, &col);
    assert_eq!(rev(&sb, &col, "HEAD:old"), ids[3]);
    assert_eq!(rev(&sb, &col, "HEAD:sub"), ids[0]);
}

/// The index can have the team's commit at a name that the branch never had without a sign of how it
/// got there. The folder was never at that commit, so the person can't have added it from there.
#[test]
fn a_submodule_staged_at_a_commit_its_folder_never_had_is_left_out() {
    let mut failed = Vec::new();
    for how in [
        "added again",
        "staged, then renamed",
        "checkout",
        "merge --quit",
    ] {
        let sb = Sandbox::new();
        let (col, ids) = shared_submodule(&sb, "sub");
        let first = rev(&sb, &col, "HEAD");
        team_moves(&sb, "sub", &ids[2]);
        let lib = sb.path().join("lib");
        let fork = ["-c", ALLOW, "submodule", "add", "-q", "--name", "fork"];
        let fork = [&fork[..], &[lib.to_str().unwrap(), "sub"]].concat();
        let (top, name) = match how {
            "added again" => {
                pull_by_hand(&sb, 6000, &col);
                sb.git(&col, &["mv", "sub", "old"]);
                sb.git_ago(5500, &col, &fork);
                checkout(&sb, 5400, &col.join("sub"), &ids[2]);
                sb.git(&col, &["add", "sub"]);
                (col, "old")
            }
            "staged, then renamed" => {
                sb.git(&col, &["fetch", "-q"]);
                sb.git(&col, &["checkout", "-q", "origin/main", "--", "sub"]);
                sb.git(&col, &["mv", "sub", "old"]);
                sb.git_ago(5500, &col, &fork);
                (col, "old")
            }
            _ => {
                // A branch that never had it. The folder is left from a pick that was given up.
                sb.git(&col, &["push", "-q", "origin", "HEAD^:refs/heads/plain"]);
                let clone = ["clone", "-q", "-b", "plain", "origin.git", "mine"];
                sb.git_ago(7000, sb.path(), &clone);
                let mine = sb.path().join("mine");
                sb.git_ago(6000, &mine, &["cherry-pick", "-n", &first]);
                let update = ["-c", ALLOW, "submodule", "update", "-q", "--init"];
                sb.git_ago(5000, &mine, &update);
                sb.git_ago(4500, &mine, &["reset", "-q", "--hard"]);
                if how == "checkout" {
                    let take = ["checkout", "-q", "origin/main", "--", ".gitmodules", "sub"];
                    sb.git(&mine, &take);
                } else {
                    let merge = ["merge", "-q", "--no-commit", "--no-ff", "origin/main"];
                    sb.git(&mine, &merge);
                    sb.git(&mine, &["merge", "--quit"]);
                }
                (mine, "sub")
            }
        };
        assert_eq!(rev(&sb, &top, &format!(":{name}")), ids[2], "{how}");
        assert_eq!(rev(&sb, &top.join(name), "HEAD"), ids[1], "{how}");
        save(&sb, 1000, &top);
        // All of them are tried, so that one failure doesn't hide the next.
        let kept = rev(&sb, &top, &format!("HEAD:{name}")) == ids[2];
        failed.extend((!kept).then_some(how));
    }
    assert!(
        failed.is_empty(),
        "the team's commit was sent back: {failed:?}"
    );
}

/// The staged update is no rename, as the new one isn't at the commit that the other had.
#[test]
fn a_submodule_i_added_beside_a_staged_update_is_committed() {
    let sb = Sandbox::new();
    let (col, ids) = shared_submodule(&sb, "sub");
    checkout(&sb, 7000, &col.join("sub"), &ids[2]);
    sb.git(&col, &["add", "sub"]);
    let lib = sb.path().join("lib");
    let add = [
        "-c",
        ALLOW,
        "submodule",
        "add",
        "-q",
        lib.to_str().unwrap(),
        "two",
    ];
    sb.git_ago(6000, &col, &add);
    checkout(&sb, 5000, &col.join("two"), &ids[0]);
    save(&sb, 4000, &col);
    assert_eq!(rev(&sb, &col, "HEAD:sub"), ids[2]);
    assert_eq!(rev(&sb, &col, "HEAD:two"), ids[0]);
}

/// Nobody else can have put it there, whether or not the branch has a commit yet.
#[test]
fn a_submodule_i_added_is_committed_at_the_tag_i_chose() {
    for unborn in [false, true] {
        let sb = Sandbox::new();
        let (lib, ids) = sb.lib(3);
        let col = match unborn {
            true => crate::git_sync::unborn(&sb),
            false => base_with(&sb, &[]),
        };
        let add = [
            "-c",
            ALLOW,
            "submodule",
            "add",
            "-q",
            lib.to_str().unwrap(),
            "sub",
        ];
        sb.git_ago(6000, &col, &add);
        checkout(&sb, 5000, &col.join("sub"), &ids[0]);
        save(&sb, 4000, &col);
        assert_eq!(rev(&sb, &col, "HEAD:sub"), ids[0], "unborn: {unborn}");
    }
}

/// The branch's log has it, so the ordinary rule answers, and the branch had none when I moved it.
#[test]
fn a_submodule_the_branch_lost_and_i_added_again_is_left_out() {
    let sb = Sandbox::new();
    let (col, ids) = shared_submodule(&sb, "sub");
    sb.git(&col, &["rm", "-q", "--cached", "sub"]);
    sb.git_ago(7000, &col, &["commit", "-q", "-m", "without it"]);
    sb.git(&col, &["add", "sub"]);
    checkout(&sb, 6000, &col.join("sub"), &ids[2]);
    save(&sb, 5000, &col);
    assert_eq!(rev(&sb, &col, "HEAD:sub"), ids[1]);
}

/// My branch never had it, but the merge staged it and not I.
#[test]
fn a_submodule_an_open_merge_brings_in_is_left_out() {
    for how in [&["--no-commit", "--no-ff"][..], &["--squash"]] {
        let sb = Sandbox::new();
        let (col, ids) = shared_submodule(&sb, "sub");
        sb.git(&col, &["branch", "-q", "plain", "HEAD^"]);
        let mine = sb.path().join("mine");
        let (from, to) = (col.to_str().unwrap(), mine.to_str().unwrap());
        sb.git(sb.path(), &["clone", "-q", "-b", "plain", from, to]);
        sb.git_ago(
            8000,
            &mine,
            &[&["merge", "-q"][..], how, &["origin/main"]].concat(),
        );
        sb.git_ago(
            7000,
            &mine,
            &["-c", ALLOW, "submodule", "update", "-q", "--init"],
        );
        checkout(&sb, 6000, &mine.join("sub"), &ids[3]);
        save(&sb, 5000, &mine);
        assert_eq!(rev(&sb, &mine, "HEAD:sub"), ids[1], "{how:?}");
    }
}

/// The person ran the update, so where it put the folder counts as their move.
#[test]
fn a_submodule_updated_in_a_merge_that_was_aborted_is_committed() {
    let sb = Sandbox::new();
    let (col, ids) = shared_submodule(&sb, "sub");
    write(&col, "a.txt", "mine\n");
    sb.git_ago(7000, &col, &["commit", "-q", "-a", "-m", "mine"]);
    teammate(&sb, &[("a.txt", Some("theirs\n"))]);
    team_moves(&sb, "sub", &ids[2]);
    sb.git(&col, &["fetch", "-q"]);
    sb.git_fails(&col, &["merge", "origin/main"]);
    sb.git_ago(6000, &col, &["-c", ALLOW, "submodule", "update", "-q"]);
    sb.git_ago(5000, &col, &["merge", "--abort"]);
    assert_eq!(rev(&sb, &col, "HEAD:sub"), ids[1]);
    save(&sb, 4000, &col);
    assert_eq!(rev(&sb, &col, "HEAD:sub"), ids[2]);
}

#[test]
fn a_submodule_with_an_odd_name_follows_the_same_rule() {
    let sb = Sandbox::new();
    let (col, ids) = shared_submodule(&sb, "d/a [b]");
    write(&col, "d/a b", "an ordinary file\n");
    team_moves(&sb, "d/a [b]", &ids[2]);
    pull_by_hand(&sb, 6000, &col);
    save(&sb, 5000, &col);
    assert_eq!(rev(&sb, &col, "HEAD:d/a [b]"), ids[2]);
    assert!(!rev(&sb, &col, "HEAD:d/a b").is_empty());
    checkout(&sb, 4000, &col.join("d/a [b]"), &ids[3]);
    save(&sb, 3000, &col);
    assert_eq!(rev(&sb, &col, "HEAD:d/a [b]"), ids[3]);
}

#[cfg(unix)]
#[test]
fn git_is_asked_only_as_much_as_needed() {
    // Each commit has its time, or the branch's log would run backwards.
    let counts = |sb: &Sandbox, col: &Path, dir: &str, ago: u64| {
        write(col, &format!("{dir}.yml"), "n\n");
        let (opts, log) = wrapped(sb, dir, "none", ":", "");
        let opts = opts.env("GIT_AUTHOR_DATE", sb.date(ago));
        let opts = opts.env("GIT_COMMITTER_DATE", sb.date(ago));
        assert!(commit_all(col, "m", &opts).unwrap().is_some());
        let log = logged(&log);
        let count = |what: &str| log.lines().filter(|line| line.contains(what)).count();
        [" diff-files ", " log -g ", " diff-tree --stdin "].map(count)
    };
    let sb = Sandbox::new();
    let col = base_with(&sb, &[]);
    assert_eq!(counts(&sb, &col, "without", 7000), [0, 0, 0]);
    let sb = Sandbox::new();
    let (col, ids) = shared_submodule(&sb, "sub");
    assert_eq!(counts(&sb, &col, "same", 7000), [1, 0, 0]);
    checkout(&sb, 5000, &col.join("sub"), &ids[2]);
    assert_eq!(counts(&sb, &col, "differs", 4000), [1, 2, 1]);
    // Without a usable move in the submodule's own log the branch's isn't read.
    checkout(&sb, 3_000_000, &col.join("sub"), &ids[3]);
    assert_eq!(counts(&sb, &col, "old", 3000), [1, 1, 0]);
    // The commit before took my move, and this one left the folder out.
    assert_eq!(rev(&sb, &col, "HEAD:sub"), ids[2]);
}

/// A clone of the branch `plain` whose refs, logs and open cherry-pick are in one store instead of
/// files. `None` when git says that it doesn't know the option.
fn reftable_clone(sb: &Sandbox, from: &Path) -> Option<PathBuf> {
    const FORMAT: &str = "--ref-format=reftable";
    let mut ask = Command::new("git");
    ask.args(["init", "-q", FORMAT, "asked"]);
    ask.current_dir(sb.path()).envs(sb.env()).env("LC_ALL", "C");
    for name in SCRUBBED {
        ask.env_remove(name);
    }
    let out = ask.output().unwrap();
    if !out.status.success() {
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(said.contains("unknown option `ref-format"), "{said}");
        return None;
    }
    let from = from.to_str().unwrap();
    let clone = ["clone", "-q", FORMAT, "-b", "plain", from, "mine"];
    sb.git_ago(7000, sb.path(), &clone);
    let mine = sb.path().join("mine");
    let format = sb.git(&mine, &["rev-parse", "--show-ref-format"]);
    assert_eq!(format, "reftable\n");
    Some(mine)
}

/// The folder is where another branch had it. No file shows that here, neither HEAD's log nor what
/// is open, so nothing may pass for the person's own.
#[test]
fn with_reftable_storage_the_teams_submodule_stays() {
    for orphan in [true, false] {
        let sb = Sandbox::new();
        let (col, ids) = shared_submodule(&sb, "sub");
        let (first, plain) = (rev(&sb, &col, "HEAD"), rev(&sb, &col, "HEAD^"));
        // The clone starts there, so that its log never has the submodule.
        sb.git(&col, &["push", "-q", "origin", "HEAD^:refs/heads/plain"]);
        teammate(&sb, &[("a.txt", Some("theirs\n"))]);
        // The folder was cloned at this commit, so its own log has it too.
        team_moves(&sb, "sub", &ids[3]);
        let Some(mine) = reftable_clone(&sb, &sb.path().join("origin.git")) else {
            return;
        };
        let update = ["-c", ALLOW, "submodule", "update", "-q", "--init"];
        if orphan {
            sb.git_ago(6000, &mine, &["checkout", "-q", &first]);
            sb.git_ago(5000, &mine, &update);
            sb.git_ago(4000, &mine, &["checkout", "-q", "origin/main"]);
            sb.git_ago(3000, &mine, &["checkout", "-q", "--orphan", "fresh"]);
        } else {
            // The team's whole work as one commit, on a base without the submodule.
            let whole = [
                "commit-tree",
                "-p",
                &plain,
                "-m",
                "all",
                "origin/main^{tree}",
            ];
            let whole = sb.git(&mine, &whole);
            sb.git_ago(6000, &mine, &["cherry-pick", "-n", &first]);
            sb.git_ago(5000, &mine, &update);
            sb.git_ago(4500, &mine, &["reset", "-q", "--hard"]);
            write(&mine, "a.txt", "mine\n");
            sb.git_ago(4000, &mine, &["commit", "-q", "-a", "-m", "mine"]);
            sb.git_fails(&mine, &["cherry-pick", whole.trim()]);
            write(&mine, "a.txt", "both\n");
            sb.git(&mine, &["add", "a.txt"]);
            rev(&sb, &mine, "CHERRY_PICK_HEAD");
        }
        assert_eq!(rev(&sb, &mine, ":sub"), ids[3]);
        assert_eq!(rev(&sb, &mine.join("sub"), "HEAD"), ids[1]);
        save(&sb, 1000, &mine);
        assert_eq!(rev(&sb, &mine, "HEAD:sub"), ids[3], "orphan: {orphan}");
    }
}

/// `git add -N` lists the folder without a commit. I named it, so it is mine to send.
#[test]
fn a_repository_listed_by_add_n_is_taken_beside_a_submodule_left_behind() {
    for file_instead in [false, true] {
        let sb = Sandbox::new();
        let (col, ids) = passed(&sb, "d/sub");
        let own = super::nested::repository(&sb, &col, "d/own");
        let at = rev(&sb, &own, "HEAD");
        sb.git(&col, &["add", "-N", "d/own"]);
        if file_instead {
            fs::remove_dir_all(&own).unwrap();
            write(&col, "d/own", "a file\n");
        }
        let want = match file_instead {
            true => "100644 blob ",
            false => &format!("160000 commit {at}"),
        };
        for folder in [".", "d"] {
            let done = stage(&col, &[folder], &sb.options_ago(5000)).unwrap();
            assert_eq!(done.submodules.left_out, ["d/sub"]);
            assert!(done.submodules.behind.is_empty() && done.repositories.is_empty());
            assert_eq!(staged(&sb, &col), ["d/new.yml", "d/own"]);
            sb.git_ago(4900, &col, &["reset", "-q"]);
            sb.git(&col, &["add", "-N", "d/own"]);
        }
        save(&sb, 4000, &col);
        let entry = sb.git(&col, &["ls-tree", "HEAD", "d/own"]);
        assert!(entry.starts_with(want), "{entry}");
        assert_eq!(rev(&sb, &col, "HEAD:d/sub"), ids[2]);
    }
}

/// What the next commit would change, hidden submodules included.
fn staged(sb: &Sandbox, col: &Path) -> Vec<String> {
    let args = [
        "diff",
        "--cached",
        "--name-only",
        "--no-renames",
        "--ignore-submodules=none",
    ];
    sb.git(col, &args).lines().map(str::to_owned).collect()
}

/// A clone whose submodule `rel` the branch has moved past, with a new file `d/new.yml`.
fn passed(sb: &Sandbox, rel: &str) -> (PathBuf, Vec<String>) {
    let (col, ids) = shared_submodule(sb, rel);
    team_moves(sb, rel, &ids[2]);
    pull_by_hand(sb, 6000, &col);
    write(&col, "d/new.yml", "n\n");
    (col, ids)
}

#[test]
fn stage_all_leaves_a_passed_submodule_out_and_its_name_takes_it() {
    let sb = Sandbox::new();
    let (col, _) = passed(&sb, "d/sub");
    let opts = sb.options_ago(5000);
    for folder in [".", "d"] {
        let done = stage(&col, &[folder], &opts).unwrap();
        assert_eq!(done.submodules.left_out, ["d/sub"]);
        assert!(done.submodules.behind.is_empty());
        let top = sb.git(&col, &["rev-parse", "--show-toplevel"]);
        assert_eq!(done.submodules.top, Path::new(top.trim_end()));
        assert!(done.repositories.is_empty() && done.conflicts.is_empty());
        assert_eq!(staged(&sb, &col), ["d/new.yml"]);
        sb.git_ago(5000, &col, &["reset", "-q"]);
    }
    for given in [&["d/sub"][..], &["./d/sub", "."], &[".", "d/sub"]] {
        let done = stage(&col, given, &opts).unwrap();
        assert_eq!(done.submodules, Default::default(), "{given:?}");
        assert!(staged(&sb, &col).contains(&"d/sub".to_owned()), "{given:?}");
        sb.git_ago(5000, &col, &["reset", "-q"]);
    }
    // One that is staged stays so, and is no longer named.
    stage(&col, &["d/sub"], &opts).unwrap();
    let done = stage(&col, &["."], &opts).unwrap();
    assert!(done.submodules.left_out.is_empty());
    assert_eq!(staged(&sb, &col), ["d/new.yml", "d/sub"]);
}

#[test]
fn stage_all_takes_a_submodule_i_moved() {
    for hidden in [false, true] {
        let sb = Sandbox::new();
        let (col, ids) = passed(&sb, "d/sub");
        if hidden {
            sb.git(&col, &["config", "submodule.d/sub.ignore", "all"]);
        }
        // Past the team's commit, then back to one that lacks it.
        for (ago, to, behind) in [(5000, 3, &[][..]), (4000, 0, &["d/sub"][..])] {
            checkout(&sb, ago, &col.join("d/sub"), &ids[to]);
            let done = stage(&col, &["."], &sb.options_ago(ago - 100)).unwrap();
            assert!(done.submodules.left_out.is_empty());
            assert_eq!(done.submodules.behind, behind);
            assert_eq!(staged(&sb, &col), ["d/new.yml", "d/sub"]);
            // Git writes this into HEAD's log, so it needs its time too.
            sb.git_ago(ago - 100, &col, &["reset", "-q"]);
        }
    }
}

#[test]
fn stage_all_in_a_subfolder_names_the_submodule_from_the_top() {
    let sb = Sandbox::new();
    let (top, _) = passed(&sb, "d/sub");
    let done = stage(&top.join("d"), &["."], &sb.options_ago(5000)).unwrap();
    assert_eq!(done.submodules.left_out, ["d/sub"]);
    assert_eq!(staged(&sb, &top), ["d/new.yml"]);
}

#[test]
fn a_conflict_a_repository_and_a_submodule_are_named_apart() {
    let sb = Sandbox::new();
    let (col, _) = passed(&sb, "d/sub");
    sb.git_ago(5900, &col, &["switch", "-q", "-c", "side"]);
    write(&col, "a.txt", "side\n");
    sb.git_ago(5800, &col, &["commit", "-q", "-m", "side", "a.txt"]);
    sb.git_ago(5700, &col, &["switch", "-q", "main"]);
    write(&col, "a.txt", "main\n");
    sb.git_ago(5600, &col, &["commit", "-q", "-m", "main", "a.txt"]);
    sb.git_fails(&col, &["merge", "side"]);
    super::nested::repository(&sb, &col, "own");
    let done = stage(&col, &["."], &sb.options_ago(5000)).unwrap();
    assert_eq!(done.conflicts, [Path::new("a.txt")]);
    assert_eq!(done.repositories, [Path::new("own")]);
    assert_eq!(done.submodules.left_out, ["d/sub"]);
    assert!(staged(&sb, &col).contains(&"d/new.yml".to_owned()));
}

// Windows has no tab in a name.
#[cfg(unix)]
#[test]
fn a_file_named_like_a_submodules_line_is_staged() {
    let sb = Sandbox::new();
    let (col, ids) = shared_submodule(&sb, "sub");
    let odd = format!("160000 {} 0\ta.txt", ids[0]);
    write(&col, &odd, "odd\n");
    write(&col, "a.txt", "changed\n");
    let done = stage(&col, &["."], &sb.options_ago(5000)).unwrap();
    assert_eq!(done.submodules, Default::default());
    let args = ["diff", "--cached", "--name-only", "-z"];
    let got = sb.git(&col, &args);
    assert_eq!(
        got.split_terminator('\0').collect::<Vec<_>>(),
        [odd.as_str(), "a.txt"]
    );
}

#[cfg(unix)]
#[test]
fn staging_without_a_submodule_asks_nothing_more() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[]);
    write(&col, "new.yml", "n\n");
    let (opts, log) = wrapped(&sb, "looking", "none", ":", "");
    stage(&col, &["."], &opts).unwrap();
    let log = logged(&log);
    for call in ["diff-files", "log -g", "--show-toplevel", "ls-files -z -m"] {
        assert!(!log.contains(call), "{call}: {log}");
    }
    assert!(
        log.lines().any(|line| line.ends_with(" add -A -- .")),
        "{log}"
    );
}

#[test]
fn stage_all_says_nothing_about_a_submodule_i_added() {
    let sb = Sandbox::new();
    let (lib, ids) = sb.lib(3);
    let col = base_with(&sb, &[]);
    let add = [
        "-c",
        ALLOW,
        "submodule",
        "add",
        "-q",
        lib.to_str().unwrap(),
        "sub",
    ];
    sb.git_ago(6000, &col, &add);
    checkout(&sb, 5000, &col.join("sub"), &ids[0]);
    let done = stage(&col, &["."], &sb.options_ago(4000)).unwrap();
    assert_eq!(done.submodules, Default::default());
}

#[test]
fn a_second_pull_passes_over_a_submodule_left_behind() {
    for (way, pull) in PULLS.into_iter().enumerate() {
        let sb = Sandbox::new();
        let (col, ids) = shared_submodule(&sb, "sub");
        for (ago, to) in [(6000, &ids[2]), (5000, &ids[3])] {
            team_moves(&sb, "sub", to);
            pull(&sb, &col, &sb.options_ago(ago));
            assert_eq!(rev(&sb, &col, "HEAD:sub"), *to);
            assert!(!is_dirty(&col, &sb.options()).unwrap());
        }
        // With an edit in the submodule and a commit of mine, which the plain pull can't replay.
        write(&col, "sub/s.yml", "an edit inside\n");
        save(&sb, 4000, &col);
        if way == 1 {
            sb.git(&col, &["push", "-q"]);
        }
        team_moves(&sb, "sub", &ids[2]);
        pull(&sb, &col, &sb.options_ago(3000));
        assert_eq!(rev(&sb, &col, "HEAD:sub"), ids[2]);
        assert_eq!(text(&col, "sub/s.yml"), "an edit inside\n");
        assert_eq!(rev(&sb, &col.join("sub"), "HEAD"), ids[1]);
    }
}

/// The status names a path from the repository's top, and the collection is a folder below it.
#[test]
fn a_collection_in_a_subfolder_goes_on_beside_it() {
    for rel in ["col/d/sub", "beside"] {
        for pull in PULLS {
            let sb = Sandbox::new();
            let (top, ids) = shared_submodule(&sb, rel);
            teammate(&sb, &[("col/r.yml", Some("r\n"))]);
            pull_by_hand(&sb, 7000, &top);
            let col = top.join("col");
            for (ago, to) in [(6000, &ids[2]), (5000, &ids[3])] {
                team_moves(&sb, rel, to);
                pull(&sb, &col, &sb.options_ago(ago));
                assert_eq!(rev(&sb, &top, &format!("HEAD:{rel}")), *to);
                assert!(!is_dirty(&col, &sb.options()).unwrap(), "{rel}");
            }
            checkout(&sb, 4000, &top.join(rel), &ids[0]);
            assert!(is_dirty(&col, &sb.options()).unwrap(), "{rel}");
        }
    }
}

/// A folder above the repository has the name of a file I edited.
#[test]
fn an_edited_file_is_never_taken_for_a_submodule() {
    let sb = Sandbox::new();
    let (col, _) = shared_submodule(&sb, "sub");
    write(&col, "a.txt", "mine\n");
    fs::create_dir(col.parent().unwrap().join("a.txt")).unwrap();
    assert!(is_dirty(&col, &sb.options()).unwrap());
    let got = pull(&sb, &col, &sb.path().join("copies"));
    assert!(matches!(got, Err(SyncError::Dirty)), "{got:?}");
}

#[test]
fn a_switch_passes_over_a_submodule_left_behind() {
    let sb = Sandbox::new();
    let (col, ids) = shared_submodule(&sb, "sub");
    sb.git(&col, &["branch", "-q", "old"]);
    team_moves(&sb, "sub", &ids[2]);
    pull_by_hand(&sb, 6000, &col);
    for (ago, name, at) in [(5000, "old", &ids[1]), (4000, "main", &ids[2])] {
        let rows = branches(&col, &sb.options()).unwrap();
        let row = rows
            .iter()
            .find(|row| row.local.as_deref() == Some(name))
            .unwrap();
        switch_branch(&col, row, &sb.options_ago(ago)).unwrap();
        assert_eq!(rev(&sb, &col, "HEAD:sub"), *at);
    }
}

#[test]
fn a_submodule_i_moved_still_has_to_be_committed_first() {
    let sb = Sandbox::new();
    let (col, ids) = shared_submodule(&sb, "sub");
    checkout(&sb, 5000, &col.join("sub"), &ids[2]);
    assert!(is_dirty(&col, &sb.options()).unwrap());
    let got = pull(&sb, &col, &sb.path().join("copies"));
    assert!(matches!(got, Err(SyncError::Dirty)), "{got:?}");
}

/// The team takes the newest commit of `lib`, and so do I, with the submodules inside it if
/// `recursive`.
fn newest_lib(sb: &Sandbox, ago: u64, col: &Path, recursive: bool) {
    let to = rev(sb, &sb.path().join("lib"), "HEAD");
    sb.git(&sb.path().join("seed/sub"), &["-c", ALLOW, "fetch", "-q"]);
    team_moves(sb, "sub", &to);
    pull_by_hand(sb, ago, col);
    let mut args = vec!["-c", ALLOW, "submodule", "update", "-q", "--init"];
    args.extend(recursive.then_some("--recursive"));
    sb.git_ago(ago - 100, col, &args);
}

/// A clone with the submodule `sub`, which has the submodule `in`. Everything is as the team has it.
fn with_inner(sb: &Sandbox) -> PathBuf {
    let (col, _) = shared_submodule(sb, "sub");
    let (lib, inner) = (sb.path().join("lib"), sb.repo("inner"));
    write(&inner, "i.yml", "1\n");
    sb.commit_all(&inner, "one");
    let url = inner.to_str().unwrap();
    sb.git(&lib, &["-c", ALLOW, "submodule", "add", "-q", url, "in"]);
    sb.commit_all(&lib, "with inner");
    newest_lib(sb, 7000, &col, true);
    assert!(clean(sb, &col));
    col
}

/// `git submodule update` without `--recursive` leaves the submodules of a submodule where they
/// were. No commit here could change that.
#[test]
fn a_submodule_of_a_submodule_does_not_stop_sync() {
    let sb = Sandbox::new();
    let col = with_inner(&sb);
    let (lib, inner) = (sb.path().join("lib"), sb.path().join("inner"));
    write(&inner, "i.yml", "2\n");
    sb.commit_all(&inner, "two");
    sb.git(
        &lib.join("in"),
        &["-c", ALLOW, "pull", "-q", "--ff-only", "origin", "main"],
    );
    sb.commit_all(&lib, "inner moved");
    newest_lib(&sb, 6000, &col, false);
    assert_eq!(sb.git(&col, &["status", "--porcelain"]), " M sub\n");
    assert!(!is_dirty(&col, &sb.options()).unwrap());
    assert!(
        commit_all(&col, "m", &sb.options_ago(5000))
            .unwrap()
            .is_none()
    );
    teammate(&sb, &[("x.txt", Some("x\n"))]);
    rebase_pull(
        &col,
        &sb.path().join("copies"),
        &CancelFlag::new(),
        &sb.options_ago(4000),
    )
    .unwrap();
    assert!(col.join("x.txt").is_file());
}

#[cfg(unix)]
#[test]
fn a_changed_file_is_dirty_after_one_call() {
    let sb = Sandbox::new();
    let (col, _) = shared_submodule(&sb, "sub");
    write(&col, "a.txt", "mine\n");
    let (opts, log) = wrapped(&sb, "looking", "none", ":", "");
    assert!(is_dirty(&col, &opts).unwrap());
    assert_eq!(logged(&log).lines().count(), 1);
}

/// The folder I open may be a link into the repository.
#[cfg(unix)]
#[test]
fn a_collection_opened_through_a_link_goes_on_beside_it() {
    let sb = Sandbox::new();
    let (top, ids) = shared_submodule(&sb, "sub");
    teammate(&sb, &[("col/r.yml", Some("r\n"))]);
    pull_by_hand(&sb, 7000, &top);
    let link = sb.path().join("link");
    std::os::unix::fs::symlink(top.join("col"), &link).unwrap();
    team_moves(&sb, "sub", &ids[2]);
    pull_by_hand(&sb, 6000, &top);
    assert!(!is_dirty(&link, &sb.options()).unwrap());
    checkout(&sb, 5000, &top.join("sub"), &ids[3]);
    assert!(is_dirty(&link, &sb.options()).unwrap());
}

/// The team takes the submodule `rel` away and puts a file at `file`.
fn a_file_for(sb: &Sandbox, rel: &str, file: &str) -> String {
    let seed = sb.path().join("seed");
    sb.git(&seed, &["switch", "-q", "main"]);
    sb.git(&seed, &["pull", "-q", "--ff-only", "origin", "main"]);
    sb.git(&seed, &["rm", "-q", "-f", rel]);
    // Git leaves the folder above it, empty.
    let _ = fs::remove_dir(seed.join(file));
    let tip = edit(sb, &seed, &[(file, Some("theirs\n"))]);
    sb.git(&seed, &["push", "-q", "origin", "main"]);
    tip
}

/// Every pull, and a switch to a branch at the team's commit that is here or only on the server.
const MOVES: [&str; 5] = ["rebase", "pull", "squash", "switch", "switch to remote"];

/// What [`go`] gives for a refusal that asks to move the folder `path` or what is in it.
fn to_move(path: &str) -> String {
    format!("{path}, to be moved")
}

/// Goes to the team's commit by `way`. An error is the submodule that a refusal names, or what else
/// went wrong.
fn go(sb: &Sandbox, way: &str, col: &Path, ago: u64) -> Result<(), String> {
    go_as(sb, way, col, ago, "next")
}

/// [`go`], where a switch goes to the branch `name`.
fn go_as(sb: &Sandbox, way: &str, col: &Path, ago: u64, name: &str) -> Result<(), String> {
    let (copies, flag) = (sb.path().join("copies"), CancelFlag::new());
    let opts = sb.options_ago(ago);
    let done = match way {
        "rebase" => rebase_pull(col, &copies, &flag, &opts).map(drop),
        "pull" => apinata_core::pull(col, &flag, &opts).map(drop),
        "squash" => squash_unpushed(col, "m", &copies, &flag, &opts).map(drop),
        _ => {
            sb.git(col, &["-c", ALLOW, "fetch", "-q"]);
            let here = way == "switch";
            if here {
                let make = ["branch", "-q", "-f", "--no-track", name, "origin/main"];
                sb.git(col, &make);
            } else {
                let to = format!("origin/main:refs/heads/{name}");
                let make = ["push", "-q", "origin", &to];
                sb.git(col, &make);
            }
            let rows = branches(col, &sb.options()).unwrap();
            let next = rows.iter().find(|row| match &row.upstream {
                _ if here => row.local.as_deref() == Some(name),
                Some(upstream) => upstream.name == name,
                None => false,
            });
            return match switch_branch(col, next.unwrap(), &opts) {
                Ok(_) => Ok(()),
                Err(SwitchError::SubmoduleInTheWay { path }) => Err(path),
                Err(SwitchError::RepositoryInTheWay { path, .. }) => Err(to_move(&path)),
                Err(SwitchError::WouldOverwrite { paths }) => Err(to_move(&paths.join(", "))),
                Err(other) => Err(format!("{way}: {other:?}")),
            };
        }
    };
    match done {
        Ok(()) => Ok(()),
        Err(SyncError::SubmoduleInTheWay { path }) => Err(path),
        Err(SyncError::RepositoryInTheWay { path, .. }) => Err(to_move(&path)),
        Err(SyncError::InTheWay { paths }) => Err(to_move(&paths.join(", "))),
        Err(other) => Err(format!("{way}: {other:?}")),
    }
}

/// `way` names the submodule `rel`, and everything stays as it was.
fn refused(sb: &Sandbox, way: &str, col: &Path, rel: &str, ago: u64) {
    refused_as(sb, way, col, rel, rel, ago);
}

/// [`refused`], where [`go`] gives `want`.
fn refused_as(sb: &Sandbox, way: &str, col: &Path, rel: &str, want: &str, ago: u64) {
    let at = || {
        let status = sb.git(col, &["status", "--porcelain=v2", "--branch"]);
        let head = |line: &&str| !line.starts_with("# branch.ab");
        let status: Vec<String> = status.lines().filter(head).map(str::to_owned).collect();
        (status, rev(sb, &col.join(rel), "HEAD"), snapshot(col))
    };
    let before = at();
    assert_eq!(go(sb, way, col, ago), Err(want.to_owned()), "{way}");
    assert_eq!(at(), before, "{way}");
    assert!(!marked(sb, col), "no move was recorded");
}

/// Sends the commit that the submodule at `sub` is at to a branch of its own.
fn push_mine(sb: &Sandbox, sub: &Path) {
    sb.git(sub, &["push", "-q", "origin", "HEAD:refs/heads/mine"]);
}

/// The command that a refusal names; the submodule's name comes after it.
const UPDATE: [&str; 7] = [
    "-c",
    ALLOW,
    "submodule",
    "update",
    "--init",
    "--recursive",
    "--checkout",
];

fn update(sb: &Sandbox, ago: u64, col: &Path, rel: &str) {
    sb.git_ago(ago, col, &[&UPDATE[..], &[rel]].concat());
}

/// A clone whose `sub` has the commit of mine that is returned, and a file `mine.yml`. The team has
/// moved `sub` since, so it isn't clear that I did.
fn with_my_commit(sb: &Sandbox) -> (PathBuf, String) {
    let (col, ids) = shared_submodule(sb, "sub");
    let sub = col.join("sub");
    write(&sub, "mine.yml", "mine\n");
    sb.git(&sub, &["add", "mine.yml"]);
    sb.git_ago(7000, &sub, &["commit", "-q", "-m", "mine"]);
    team_moves(sb, "sub", &ids[2]);
    pull_by_hand(sb, 6000, &col);
    let mine = rev(sb, &sub, "HEAD");
    (col, mine)
}

/// It isn't clear that I moved the submodule, so nothing stops for that. The file would still take
/// the folder away, and with it the only place where I see my commit.
#[test]
fn a_file_for_a_submodule_with_a_commit_of_mine_is_refused() {
    for (rel, file) in [("sub", "sub"), ("d/sub", "d")] {
        for way in MOVES {
            let sb = Sandbox::new();
            let (col, ids) = shared_submodule(&sb, rel);
            let sub = col.join(rel);
            write(&sub, "s.yml", "mine\n");
            sb.git_ago(7000, &sub, &["commit", "-q", "-a", "-m", "mine"]);
            let mine = rev(&sb, &sub, "HEAD");
            team_moves(&sb, rel, &ids[2]);
            pull_by_hand(&sb, 6000, &col);
            assert!(!is_dirty(&col, &sb.options()).unwrap(), "unclear");
            let tip = a_file_for(&sb, rel, file);
            refused(&sb, way, &col, rel, 5000);
            // What the refusal says to do lets it through.
            push_mine(&sb, &sub);
            update(&sb, 4500, &col, rel);
            go(&sb, way, &col, 4000).unwrap();
            assert_eq!(rev(&sb, &col, "HEAD"), tip);
            assert_eq!(text(&col, file), "theirs\n");
            assert_eq!(rev(&sb, &sb.path().join("lib"), "mine"), mine);
        }
    }
}

#[test]
fn a_file_for_a_submodule_that_is_only_behind_goes_on() {
    for (rel, file) in [("sub", "sub"), ("d/sub", "d")] {
        for way in MOVES {
            let sb = Sandbox::new();
            let (col, ids) = shared_submodule(&sb, rel);
            team_moves(&sb, rel, &ids[2]);
            pull_by_hand(&sb, 6000, &col);
            assert_eq!(rev(&sb, &col.join(rel), "HEAD"), ids[1]);
            let tip = a_file_for(&sb, rel, file);
            go(&sb, way, &col, 5000).unwrap();
            assert_eq!(rev(&sb, &col, "HEAD"), tip, "{way}");
            assert_eq!(text(&col, file), "theirs\n");
            assert!(clean(&sb, &col));
        }
    }
}

/// No pull here fetches for a submodule, so the folder may not have the team's commit to compare
/// with.
#[test]
fn a_file_for_a_submodule_that_cannot_be_compared_is_refused() {
    for way in MOVES {
        let sb = Sandbox::new();
        let (col, _) = shared_submodule(&sb, "sub");
        let lib = sb.path().join("lib");
        write(&lib, "s.yml", "later\n");
        sb.commit_all(&lib, "later");
        let fetch = ["-c", ALLOW, "fetch", "-q"];
        sb.git(&sb.path().join("seed/sub"), &fetch);
        team_moves(&sb, "sub", &rev(&sb, &lib, "HEAD"));
        PULLS[0](&sb, &col, &sb.options_ago(6000));
        a_file_for(&sb, "sub", "sub");
        refused(&sb, way, &col, "sub", 5000);
        update(&sb, 4500, &col, "sub");
        go(&sb, way, &col, 4000).unwrap();
        assert_eq!(text(&col, "sub"), "theirs\n");
    }
}

/// Only the submodule inside `sub` has a commit of mine, which git deletes with the rest.
#[test]
fn a_file_for_a_submodule_with_a_commit_of_mine_further_in_is_refused() {
    for staged in [false, true] {
        for way in MOVES {
            let sb = Sandbox::new();
            let col = with_inner(&sb);
            let (sub, inner) = (col.join("sub"), col.join("sub/in"));
            write(&inner, "i.yml", "mine\n");
            sb.git_ago(6000, &inner, &["commit", "-q", "-a", "-m", "mine"]);
            let mine = rev(&sb, &inner, "HEAD");
            if staged {
                sb.git(&sub, &["add", "in"]);
            }
            let tip = a_file_for(&sb, "sub", "sub");
            refused(&sb, way, &col, "sub", 5000);
            assert_eq!(rev(&sb, &inner, "HEAD"), mine);
            // What the refusal says to do lets it through.
            if staged {
                sb.git_ago(4800, &sub, &["commit", "-q", "-m", "mine"]);
                push_mine(&sb, &sub);
            }
            push_mine(&sb, &inner);
            update(&sb, 4500, &col, "sub");
            go(&sb, way, &col, 4000).unwrap();
            assert_eq!(rev(&sb, &col, "HEAD"), tip);
            assert_eq!(text(&col, "sub"), "theirs\n");
            assert_eq!(rev(&sb, &sb.path().join("inner"), "mine"), mine);
        }
    }
}

/// The system writes such a file again and again, and there is nothing to push.
#[test]
fn a_system_file_further_in_does_not_stop_a_pull() {
    for name in [".DS_Store", "Thumbs.db"] {
        for way in &MOVES[..3] {
            let sb = Sandbox::new();
            let col = with_inner(&sb);
            write(&col, &format!("sub/in/{name}"), "x\n");
            let tip = a_file_for(&sb, "sub", "sub");
            go(&sb, way, &col, 5000).unwrap();
            assert_eq!(rev(&sb, &col, "HEAD"), tip);
            assert_eq!(text(&col, "sub"), "theirs\n");
        }
    }
}

/// The submodule in the middle tells git to say nothing about the innermost one.
#[test]
fn a_hidden_commit_of_mine_two_levels_in_is_refused() {
    for way in MOVES {
        let sb = Sandbox::new();
        let col = with_inner(&sb);
        let (lib, inner) = (sb.path().join("lib"), sb.path().join("inner"));
        let deepest = sb.repo("deepest");
        write(&deepest, "d.yml", "1\n");
        sb.commit_all(&deepest, "one");
        let url = deepest.to_str().unwrap();
        sb.git(
            &inner,
            &["-c", ALLOW, "submodule", "add", "-q", url, "deep"],
        );
        let hide = [
            "config",
            "-f",
            ".gitmodules",
            "submodule.deep.ignore",
            "all",
        ];
        sb.git(&inner, &hide);
        sb.commit_all(&inner, "with deep");
        let pull = ["-c", ALLOW, "pull", "-q", "--ff-only", "origin", "main"];
        sb.git(&lib.join("in"), &pull);
        sb.commit_all(&lib, "inner moved");
        newest_lib(&sb, 6500, &col, true);

        let deep = col.join("sub/in/deep");
        write(&deep, "d.yml", "mine\n");
        sb.git_ago(6000, &deep, &["commit", "-q", "-a", "-m", "mine"]);
        let mine = rev(&sb, &deep, "HEAD");
        a_file_for(&sb, "sub", "sub");
        refused(&sb, way, &col, "sub", 5000);
        assert_eq!(rev(&sb, &deep, "HEAD"), mine);
        push_mine(&sb, &deep);
        update(&sb, 4500, &col, "sub");
        go(&sb, way, &col, 4000).unwrap();
        assert_eq!(text(&col, "sub"), "theirs\n");
        assert_eq!(rev(&sb, &deepest, "mine"), mine);
    }
}

/// Emptied first, the folder would lose its git folder, and with that my commit its place.
#[test]
fn a_folder_for_a_submodule_with_a_commit_of_mine_asks_to_push_first() {
    for way in MOVES {
        let sb = Sandbox::new();
        let (col, mine) = with_my_commit(&sb);
        let sub = col.join("sub");
        write(&sub, "mine.yml", "edited\n");
        write(&sub, "note.yml", "new\n");
        let tip = a_file_for(&sb, "sub", "sub/s.yml");
        refused(&sb, way, &col, "sub", 5000);

        // Without the commit that the text asks for, git stops and the edit stays.
        push_mine(&sb, &sub);
        assert!(
            !fed(&sb, &col, &[&UPDATE[..], &["sub"]].concat(), "")
                .status
                .success()
        );
        assert_eq!(text(&sub, "mine.yml"), "edited\n");
        assert_eq!(rev(&sb, &sub, "HEAD"), mine);
        sb.git_ago(4800, &sub, &["commit", "-q", "-a", "-m", "the edit"]);
        let edit = rev(&sb, &sub, "HEAD");
        push_mine(&sb, &sub);
        update(&sb, 4500, &col, "sub");

        // Nothing of mine but the new file is in there by now.
        assert_eq!(go(&sb, way, &col, 4000), Err(to_move("sub")), "{way}");
        empty(&sb, &sub);
        go(&sb, way, &col, 3000).unwrap();
        assert_eq!(rev(&sb, &col, "HEAD"), tip);
        assert_eq!(text(&col, "sub/s.yml"), "theirs\n");
        assert_eq!(text(&sb.path().join("away"), "note.yml"), "new\n");
        assert_eq!(rev(&sb, &sb.path().join("lib"), "mine"), edit);
        assert_eq!(rev(&sb, &sb.path().join("lib"), "mine^"), mine);
    }
}

/// Such a folder can move: its git folder goes with it. Git may have no address to update it from.
#[test]
fn a_submodule_with_its_git_folder_inside_is_emptied() {
    for file in ["sub", "sub/s.yml"] {
        for way in MOVES {
            let sb = Sandbox::new();
            let (col, mine) = with_my_commit(&sb);
            let (sub, away) = (col.join("sub"), sb.path().join("away"));
            sb.git(&sub, &["config", "--unset", "core.worktree"]);
            fs::remove_file(sub.join(".git")).unwrap();
            fs::rename(col.join(".git/modules/sub"), sub.join(".git")).unwrap();
            a_file_for(&sb, "sub", file);
            refused_as(&sb, way, &col, "sub", &to_move("sub"), 5000);
            empty(&sb, &sub);
            go(&sb, way, &col, 4000).unwrap();
            assert_eq!(text(&col, file), "theirs\n");
            assert_eq!(rev(&sb, &away, "HEAD"), mine);
        }
    }
}

/// With these settings a `submodule update` without `--checkout` keeps my commit in the folder.
#[test]
fn the_advice_works_whatever_the_update_setting() {
    for setting in ["merge", "rebase", "none"] {
        let sb = Sandbox::new();
        let (col, mine) = with_my_commit(&sb);
        sb.git(&col, &["config", "submodule.sub.update", setting]);
        a_file_for(&sb, "sub", "sub");
        refused(&sb, "rebase", &col, "sub", 5000);
        push_mine(&sb, &col.join("sub"));
        let there = || rev(&sb, &col.join("sub"), "HEAD");
        let wanted = rev(&sb, &col, ":sub");
        sb.git_ago(4800, &col, &[&UPDATE[..6], &["sub"]].concat());
        assert_ne!(there(), wanted, "{setting}");
        update(&sb, 4500, &col, "sub");
        assert_eq!(there(), wanted, "{setting}");
        go(&sb, "rebase", &col, 4000).unwrap();
        assert_eq!(text(&col, "sub"), "theirs\n");
        assert_eq!(rev(&sb, &sb.path().join("lib"), "mine"), mine);
    }
}

/// With the setting `submodule.recurse` git moves the folders of submodules along. The team moves
/// `sub`, or takes it away if `gone`, and mine has to stay as it is.
fn stays_with_recursion(gone: bool, committed: bool) {
    for way in MOVES {
        let sb = Sandbox::new();
        let (col, ids) = shared_submodule(&sb, "sub");
        let sub = col.join("sub");
        if committed {
            // A file that no other commit has, so git sees no conflict.
            write(&sub, "mine.yml", "mine\n");
            sb.git(&sub, &["add", "mine.yml"]);
            sb.git_ago(7000, &sub, &["commit", "-q", "-m", "mine"]);
            team_moves(&sb, "sub", &ids[2]);
            pull_by_hand(&sb, 6000, &col);
        } else {
            write(&sub, "s.yml", "mine\n");
        }
        let before = (rev(&sb, &sub, "HEAD"), snapshot(&sub));
        sb.git(&col, &["config", "submodule.recurse", "true"]);
        if gone {
            a_file_for(&sb, "sub", "other.yml");
        } else {
            team_moves(&sb, "sub", &ids[3]);
        }
        go(&sb, way, &col, 5000).unwrap();
        let tip = rev(&sb, &sb.path().join("seed"), "HEAD");
        assert_eq!(rev(&sb, &col, "HEAD"), tip, "{way}");
        assert_eq!((rev(&sb, &sub, "HEAD"), snapshot(&sub)), before, "{way}");
    }
}

#[test]
fn recursion_leaves_a_submodule_with_my_commit_where_it_is() {
    stays_with_recursion(false, true);
}

#[test]
fn recursion_leaves_a_submodule_with_my_commit_that_the_team_took_away() {
    stays_with_recursion(true, true);
}

#[test]
fn recursion_leaves_a_submodule_with_my_edit() {
    stays_with_recursion(false, false);
    stays_with_recursion(true, false);
}

#[test]
fn the_texts_say_what_happened_and_what_to_do() {
    let names = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
    let mut notes = SubmoduleNotes::default();
    assert_eq!((notes.left_out_text(), notes.behind_text()), (None, None));
    assert_eq!(notes.staged_behind_text(), None);
    notes.top = PathBuf::from("/repo");
    notes.left_out = names(&["sub"]);
    notes.behind = names(&["lib"]);
    assert_eq!(
        notes.left_out_text().unwrap(),
        "Left out: sub. This submodule is at another commit than your branch has, and it isn't \
         clear that you chose that. To get your branch's version, run `git submodule update --init \
         --recursive --checkout` with its name in /repo. If you made commits in it, put them on a \
         branch first. Also copy the files there that git ignores to a folder outside your \
         collection's git repository first, since the command may replace them. To commit \
         your version instead, run `git add` with its name."
    );
    assert_eq!(
        notes.behind_text().unwrap(),
        "Committed lib at your version, which may not include your team's last update of it."
    );
    assert_eq!(
        notes.staged_behind_text().unwrap(),
        "Staged lib at your version, which may not include your team's last update of it."
    );
    notes.left_out = names(&["a", "b"]);
    notes.behind = names(&["c", "d"]);
    assert_eq!(
        notes.left_out_text().unwrap(),
        "Left out: a, b. These submodules are at other commits than your branch has, and it isn't \
         clear that you chose that. To get your branch's versions, run `git submodule update \
         --init --recursive --checkout` with their names in /repo. If you made commits in them, put \
         them on a branch first. Also copy the files there that git ignores to a folder outside \
         your collection's git repository first, since the command may replace them. To \
         commit your version of one instead, run `git add` with its name."
    );
    assert_eq!(
        notes.behind_text().unwrap(),
        "Committed c, d at your versions, which may not include your team's last updates of them."
    );
    assert_eq!(
        notes.staged_behind_text().unwrap(),
        "Staged c, d at your versions, which may not include your team's last updates of them."
    );
}

/// The team takes the submodule out, which leaves my copy, and brings it back at another commit.
#[test]
fn a_submodule_comes_back_to_its_own_copy() {
    for pull in PULLS {
        let sb = Sandbox::new();
        let (col, ids) = shared_submodule(&sb, "sub");
        on_main(&sb, |seed| {
            sb.git(seed, &["update-index", "--force-remove", "sub"]);
        });
        pull(&sb, &col, &sb.options_ago(7000));
        write(&col, "sub/s.yml", "an edit inside\n");
        on_main(&sb, |seed| add_submodule(&sb, seed, "sub", &ids[2]));
        pull(&sb, &col, &sb.options_ago(6000));
        assert_eq!(text(&col, "sub/s.yml"), "an edit inside\n");
        save(&sb, 5000, &col);
        assert_eq!(rev(&sb, &col, "HEAD:sub"), ids[2], "the copy was not sent");
    }
}

/// The team takes `sub` out of the branch, and out of `.gitmodules` unless it stays `listed` there,
/// and I pull that. My copy stays.
fn taken_out(sb: &Sandbox, col: &Path, listed: bool) {
    on_main(sb, |seed| {
        sb.git(seed, &["update-index", "--force-remove", "sub"]);
        if !listed {
            sb.git(seed, &["update-index", "--force-remove", ".gitmodules"]);
        }
    });
    pull_by_hand(sb, 7000, col);
}

/// The team brings `sub` back at the commit `to`; returns the new tip.
fn brought_back(sb: &Sandbox, to: &str) -> String {
    on_main(sb, |seed| {
        sb.git(seed, &["add", ".gitmodules"]);
        add_submodule(sb, seed, "sub", to);
    })
}

/// With the setting `submodule.recurse` git would reset the folder of a submodule that is new to the
/// branch, without a word where `.gitmodules` didn't list it. My commit or my edit in it has to stay,
/// also when the copy is at the team's commit.
#[test]
fn a_submodule_that_comes_back_leaves_what_is_mine_in_its_copy() {
    let mut lost = Vec::new();
    for recurse in ["false", "true"] {
        for (committed, to, listed) in [
            (true, 2, false),
            (false, 2, false),
            (true, 2, true),
            (false, 2, true),
            (false, 1, true),
        ] {
            for way in MOVES {
                let sb = Sandbox::new();
                let (col, ids) = shared_submodule(&sb, "sub");
                let sub = col.join("sub");
                taken_out(&sb, &col, listed);
                if committed {
                    write(&sub, "mine.yml", "mine\n");
                    sb.git(&sub, &["add", "mine.yml"]);
                    sb.git_ago(6000, &sub, &["commit", "-q", "-m", "mine"]);
                } else {
                    write(&sub, "s.yml", "mine\n");
                }
                let before = (rev(&sb, &sub, "HEAD"), snapshot(&sub));
                sb.git(&col, &["config", "submodule.recurse", recurse]);
                let tip = brought_back(&sb, &ids[to]);
                let got = go(&sb, way, &col, 5000);
                let case = format!(
                    "{way}, recurse {recurse}, committed {committed}, to {to}, listed {listed}"
                );
                let commit = rev(&sb, &sub, "HEAD") == before.0;
                if got.is_err() || (rev(&sb, &sub, "HEAD"), snapshot(&sub)) != before {
                    lost.push(format!("{case}: {got:?}, my commit is there: {commit}"));
                    continue;
                }
                assert_eq!(rev(&sb, &col, "HEAD"), tip, "{case}");
                // Git shows it, and a commit of everything doesn't send it.
                let status = sb.git(&col, &["status", "--porcelain"]);
                assert_eq!(status, " M sub\n", "{case}");
                save(&sb, 4000, &col);
                assert_eq!(rev(&sb, &col, "HEAD:sub"), ids[to], "{case}");
            }
        }
    }
    assert!(lost.is_empty(), "{lost:#?}");
}

/// The team moves the submodule to the folder `lib/sub` while I am on a branch without it, where a
/// file is if `over_a_file`. Git would drive both folders from one git folder, and check the team's
/// commit out over mine. The move leaves the new folder empty, so the next one could do it too.
fn leaves_my_copy_alone(over_a_file: bool) {
    let mut lost = Vec::new();
    for way in MOVES {
        let sb = Sandbox::new();
        let (col, ids) = shared_submodule(&sb, "sub");
        let sub = col.join("sub");
        taken_out(&sb, &col, true);
        if over_a_file {
            on_main(&sb, |seed| {
                write(seed, "lib/sub", "a file\n");
                sb.git(seed, &["add", "lib/sub"]);
            });
            pull_by_hand(&sb, 6500, &col);
        }
        write(&sub, "mine.yml", "mine\n");
        sb.git(&sub, &["add", "mine.yml"]);
        sb.git_ago(6000, &sub, &["commit", "-q", "-m", "mine"]);
        let before = (rev(&sb, &sub, "HEAD"), snapshot(&sub));
        sb.git(&col, &["config", "submodule.recurse", "true"]);
        for (ago, name, to) in [(5000, "next", 2), (4000, "later", 3)] {
            let tip = on_main(&sb, |seed| {
                let key = "submodule.sub.path";
                sb.git(seed, &["config", "-f", ".gitmodules", key, "lib/sub"]);
                sb.git(seed, &["add", ".gitmodules"]);
                if over_a_file && name == "next" {
                    sb.git(seed, &["update-index", "--force-remove", "lib/sub"]);
                }
                add_submodule(&sb, seed, "lib/sub", &ids[to]);
            });
            let got = go_as(&sb, way, &col, ago, name);
            if got.is_err() || (rev(&sb, &sub, "HEAD"), snapshot(&sub)) != before {
                lost.push(format!("{way} to {name}: {got:?}"));
                break;
            }
            assert_eq!(rev(&sb, &col, "HEAD"), tip, "{way} to {name}");
        }
    }
    assert!(lost.is_empty(), "{lost:#?}");
}

#[test]
fn a_submodule_that_comes_to_another_folder_leaves_my_copy_alone() {
    leaves_my_copy_alone(false);
}

#[test]
fn a_submodule_that_comes_in_the_place_of_a_file_leaves_my_copy_alone() {
    leaves_my_copy_alone(true);
}

/// Without its `.git` the copy is a folder of files, which a switch carries over, and so does the
/// next one: to git the submodule there isn't checked out.
#[test]
fn a_submodule_that_comes_to_a_folder_with_files_leaves_them() {
    for way in &MOVES[3..] {
        let sb = Sandbox::new();
        let (col, ids) = shared_submodule(&sb, "sub");
        taken_out(&sb, &col, false);
        fs::remove_file(col.join("sub/.git")).unwrap();
        write(&col, "sub/s.yml", "mine\n");
        sb.git(&col, &["config", "submodule.recurse", "true"]);
        for (ago, name, to) in [(5000, "next", 2), (4000, "later", 3)] {
            let tip = brought_back(&sb, &ids[to]);
            go_as(&sb, way, &col, ago, name).unwrap();
            assert_eq!(rev(&sb, &col, "HEAD"), tip);
            assert_eq!(text(&col, "sub/s.yml"), "mine\n", "{way} to {name}");
        }
    }
}

/// The setting moves a submodule along that is checked out and as the branch has it.
#[test]
fn recursion_still_moves_a_submodule_with_nothing_of_mine() {
    for way in &MOVES[3..] {
        let sb = Sandbox::new();
        let (col, ids) = shared_submodule(&sb, "sub");
        sb.git(&col, &["config", "submodule.recurse", "true"]);
        team_moves(&sb, "sub", &ids[2]);
        go(&sb, way, &col, 5000).unwrap();
        assert_eq!(rev(&sb, &col.join("sub"), "HEAD"), ids[2], "{way}");
        assert_eq!(text(&col, "sub/s.yml"), "2\n");
        assert!(clean(&sb, &col));
    }
}

/// Where nothing of mine is in the way, the setting still does what it is for.
#[test]
fn recursion_still_fills_a_submodule_that_comes_back() {
    for empty_folder in [false, true] {
        let sb = Sandbox::new();
        let (col, ids) = shared_submodule(&sb, "sub");
        sb.git(&col, &["branch", "-q", "plain", "HEAD^"]);
        sb.git(&col, &["config", "submodule.recurse", "true"]);
        for (ago, name) in [(5000, "plain"), (4000, "main")] {
            let rows = branches(&col, &sb.options()).unwrap();
            let mut rows = rows.iter();
            let row = rows.find(|row| row.local.as_deref() == Some(name)).unwrap();
            switch_branch(&col, row, &sb.options_ago(ago)).unwrap();
            if name == "plain" {
                assert!(!col.join("sub").exists());
                if empty_folder {
                    fs::create_dir(col.join("sub")).unwrap();
                }
            }
        }
        assert_eq!(text(&col, "sub/s.yml"), "1\n");
        assert_eq!(rev(&sb, &col.join("sub"), "HEAD"), ids[1]);
        assert!(clean(&sb, &col));
    }
}

/// A linked worktree keeps its submodules in a git folder of its own.
#[test]
fn a_submodule_comes_back_to_its_copy_in_a_linked_worktree() {
    let sb = Sandbox::new();
    let (col, ids) = shared_submodule(&sb, "sub");
    let other = sb.path().join("other");
    let at = other.to_str().unwrap();
    sb.git(&col, &["worktree", "add", "-q", "-b", "other", at, "main"]);
    let fill = ["-c", ALLOW, "submodule", "update", "-q", "--init"];
    sb.git_ago(7500, &other, &fill);
    sb.git_ago(7000, &other, &["reset", "-q", "--hard", "HEAD^"]);
    checkout(&sb, 6000, &other.join("sub"), &ids[2]);
    go(&sb, "switch", &other, 5000).unwrap();
    assert_eq!(rev(&sb, &other, "HEAD:sub"), ids[1]);
    assert_eq!(rev(&sb, &other.join("sub"), "HEAD"), ids[2]);
}

/// A repository whose git folder is somewhere else is not this one's submodule.
#[test]
fn a_repository_with_its_git_folder_elsewhere_still_stops_the_pull() {
    let sb = Sandbox::new();
    let (col, ids) = shared_submodule(&sb, "sub");
    let elsewhere = sb.path().join("else.git");
    let init = [
        "init",
        "-q",
        "--separate-git-dir",
        elsewhere.to_str().unwrap(),
        "own",
    ];
    sb.git(&col, &init);
    write(&col, "own/n.yml", "n\n");
    sb.commit_all(&col.join("own"), "own");
    assert!(col.join("own/.git").is_file());
    on_main(&sb, |seed| add_submodule(&sb, seed, "own", &ids[2]));
    stops_at_own(&sb, &col);
}

/// A copy that I made of the folder of `sub` still leads to the git folder of `sub`, so a commit
/// checked out in the one would change the other.
#[test]
fn a_copy_of_another_submodule_still_stops_the_pull() {
    let sb = Sandbox::new();
    let (col, ids) = shared_submodule(&sb, "sub");
    let link = fs::read_to_string(col.join("sub/.git")).unwrap();
    write(&col, "own/.git", &link);
    write(&col, "own/s.yml", "1\n");
    on_main(&sb, |seed| add_submodule(&sb, seed, "own", &ids[2]));
    stops_at_own(&sb, &col);
}

fn stops_at_own(sb: &Sandbox, col: &Path) {
    let before = (rev(sb, col, "HEAD"), snapshot(col));
    let got = pull(sb, col, &sb.path().join("copies"));
    assert!(
        matches!(&got, Err(SyncError::RepositoryInTheWay { path, submodule: true, tracked: false })
            if path == "own"),
        "{got:?}"
    );
    assert_eq!((rev(sb, col, "HEAD"), snapshot(col)), before);
}
