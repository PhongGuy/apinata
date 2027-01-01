use crate::cli_git_clone::{cli, cloned, err_text, out_text};
use crate::git_support::{Sandbox, write};

use std::path::Path;

/// Commit `file` on origin's `main` from the seed work tree and return the new tip.
pub fn advance(sb: &Sandbox, file: &str) -> String {
    let seed = sb.path().join("seed");
    sb.git(&seed, &["switch", "-q", "main"]);
    write(&seed, file, &format!("{file}\n"));
    sb.commit_all(&seed, file);
    sb.git(&seed, &["push", "-q", "origin", "main"]);
    head(sb, &seed)
}

pub fn head(sb: &Sandbox, repo: &Path) -> String {
    sb.git(repo, &["rev-parse", "HEAD"]).trim().to_owned()
}

pub fn local_commit(sb: &Sandbox, repo: &Path, file: &str) {
    write(repo, file, &format!("{file}\n"));
    sb.commit_all(repo, file);
}

/// Run `apinata <args>` in `cwd`, require exit 3, and return stderr.
pub fn fails(sb: &Sandbox, cwd: &Path, args: &[&str]) -> String {
    err_text(&cli(sb, cwd).args(args).assert().code(3))
}

#[test]
fn pull_fast_forwards_and_prints_the_range() {
    let sb = Sandbox::new();
    let col = cloned(&sb);
    let before = head(&sb, &col);
    let tip = advance(&sb, "c.txt");
    let out = cli(&sb, &col).args(["git", "pull"]).assert().code(0);
    assert_eq!(
        out_text(&out),
        format!(
            "Fast-forwarded main to origin/main ({}..{})\n",
            &before[..7],
            &tip[..7]
        )
    );
    assert_eq!(head(&sb, &col), tip);
}

#[test]
fn pull_with_nothing_new_says_up_to_date_and_counts_local_commits() {
    let sb = Sandbox::new();
    let col = cloned(&sb);
    let out = cli(&sb, &col).args(["git", "pull"]).assert().code(0);
    assert_eq!(out_text(&out), "main is up to date with origin/main\n");
    assert!(!err_text(&out).contains("ahead"));
    local_commit(&sb, &col, "d.txt");
    let err = err_text(&cli(&sb, &col).args(["git", "pull"]).assert().code(0));
    assert!(
        err.contains("note: main is 1 commit ahead of origin/main\n"),
        "{err}"
    );
    local_commit(&sb, &col, "e.txt");
    let err = err_text(&cli(&sb, &col).args(["git", "pull"]).assert().code(0));
    assert!(
        err.contains("note: main is 2 commits ahead of origin/main\n"),
        "{err}"
    );
}

#[test]
fn pull_json_is_the_result_and_the_collection_flag_works() {
    let sb = Sandbox::new();
    let col = cloned(&sb);
    let before = head(&sb, &col);
    let tip = advance(&sb, "c.txt");
    let out = cli(&sb, sb.path())
        .args(["git", "pull", "--json", "--collection"])
        .arg(&col)
        .assert()
        .code(0);
    let v: serde_json::Value = serde_json::from_str(&out_text(&out)).unwrap();
    assert_eq!(
        v,
        serde_json::json!({"branch": "main", "upstream": "origin/main", "from": before, "to": tip, "ahead": 0})
    );
}

#[test]
fn push_prints_the_range_or_up_to_date() {
    let sb = Sandbox::new();
    let col = cloned(&sb);
    let before = head(&sb, &col);
    local_commit(&sb, &col, "d.txt");
    let after = head(&sb, &col);
    let out = cli(&sb, &col).args(["git", "push"]).assert().code(0);
    assert_eq!(
        out_text(&out),
        format!(
            "Pushed main to origin/main ({}..{})\n",
            &before[..7],
            &after[..7]
        )
    );
    let out = cli(&sb, &col).args(["git", "push"]).assert().code(0);
    assert_eq!(out_text(&out), "origin/main is up to date\n");
}

#[test]
fn push_set_upstream_publishes_a_new_branch_text_and_json() {
    let sb = Sandbox::new();
    let col = cloned(&sb);
    sb.git(&col, &["switch", "-q", "-c", "topic"]);
    local_commit(&sb, &col, "t.txt");
    let out = cli(&sb, &col)
        .args(["git", "push", "--set-upstream", "origin"])
        .assert()
        .code(0);
    assert_eq!(
        out_text(&out),
        "Pushed topic to origin/topic (new branch); topic now tracks origin/topic\n"
    );
    sb.git(&col, &["switch", "-q", "-c", "next"]);
    local_commit(&sb, &col, "n.txt");
    let tip = head(&sb, &col);
    let out = cli(&sb, &col)
        .args(["git", "push", "--set-upstream", "origin", "--json"])
        .assert()
        .code(0);
    let v: serde_json::Value = serde_json::from_str(&out_text(&out)).unwrap();
    assert_eq!(
        v,
        serde_json::json!({"branch": "next", "upstream": "origin/next", "from": null, "to": tip, "upstream_set": true})
    );
}

#[test]
fn refusals_and_a_missing_collection_exit_three() {
    let sb = Sandbox::new();
    let col = cloned(&sb);
    write(&col, "new.txt", "x\n");
    assert!(fails(&sb, &col, &["git", "pull"]).contains("commit or discard your changes"));
    std::fs::remove_file(col.join("new.txt")).unwrap();
    let err = fails(&sb, &col, &["git", "push", "--set-upstream", "nope"]);
    assert!(err.contains("nope is not a configured remote"), "{err}");
    sb.git(&col, &["switch", "-q", "--detach"]);
    assert!(fails(&sb, &col, &["git", "pull"]).contains("detached"));
    let plain = sb.path().join("plain");
    std::fs::create_dir(&plain).unwrap();
    fails(&sb, &plain, &["git", "pull"]);
    fails(&sb, &plain, &["git", "push"]);
}

#[test]
fn a_pull_and_a_switch_leave_my_ignored_file_alone() {
    let sb = Sandbox::new();
    let col = cloned(&sb);
    sb.git(&col, &["switch", "-q", "-c", "topic"]);
    local_commit(&sb, &col, ".env");
    sb.git(&col, &["push", "-q", "origin", "topic"]);
    sb.git(&col, &["switch", "-q", "main"]);
    advance(&sb, ".env");
    write(&col, ".git/info/exclude", ".env\n");
    write(&col, ".env", "TOKEN=mine\n");
    let before = head(&sb, &col);

    let pull = "error: Nothing was pulled: it would replace your own .env, which git does not \
                track. Move it to another folder, then pull again.\n";
    let err = fails(&sb, &col, &["git", "pull"]);
    assert!(err.contains(pull), "{err}");
    let out = cli(&sb, &col)
        .args(["git", "pull", "--json"])
        .assert()
        .code(3);
    assert_eq!(out_text(&out), "");
    assert!(err_text(&out).contains(pull), "{}", err_text(&out));

    let err = fails(&sb, &col, &["git", "switch", "topic"]);
    let switch = "error: Switching would overwrite the untracked file .env. Move it, then switch \
                  again.\n";
    assert!(err.contains(switch), "{err}");
    assert_eq!(head(&sb, &col), before);
    assert_eq!(
        std::fs::read_to_string(col.join(".env")).unwrap(),
        "TOKEN=mine\n"
    );
}

#[test]
fn a_switch_leaves_my_files_around_a_submodule_alone() {
    // Where the submodule is, the file the branch has in its place, my ignored file, what is said.
    for (at, file, mine, told) in [
        (
            "d/sub",
            "d",
            "d/sub/w.log",
            "error: Switching would overwrite the untracked file d/sub/w.log. Move it, then switch \
             again.\n",
        ),
        (
            "sub",
            "sub/x",
            "sub/x/f.log",
            "error: Nothing was changed: the branch has one or more files in the place of sub, \
             but the folder sub on this computer is a git repository of its own. Going on could \
             change what your team has there or what you have in that folder. Move everything in it to a folder outside your collection's git repository, \
             hidden files too and .git last, and leave sub itself empty. Then try again.\n",
        ),
    ] {
        let sb = Sandbox::new();
        let col = cloned(&sb);
        let lib = sb.repo("lib");
        write(&lib, ".gitignore", "*.log\n");
        sb.commit_all(&lib, "lib");
        let git = |args: &[&str]| sb.git(&col, args);
        let sub = format!("160000,{},{at}", head(&sb, &lib));
        git(&["update-index", "--add", "--cacheinfo", &sub]);
        git(&["commit", "-q", "-m", "sub"]);
        let apart = format!("--separate-git-dir={}", sb.path().join("sub.git").display());
        git(&["clone", "-q", &apart, lib.to_str().unwrap(), at]);
        git(&["switch", "-q", "-c", "topic"]);
        let blob = git(&["rev-parse", "HEAD:a.txt"]);
        let entry = format!("100644,{},{file}", blob.trim());
        git(&["update-index", "--force-remove", at]);
        git(&["update-index", "--add", "--cacheinfo", &entry]);
        git(&["commit", "-q", "-m", "topic"]);
        git(&["push", "-q", "origin", "topic"]);
        // Without a checkout, since the files on disk never followed the index.
        git(&["symbolic-ref", "HEAD", "refs/heads/main"]);
        git(&["read-tree", "main"]);
        write(&col, mine, "mine\n");
        assert_eq!(git(&["status", "--porcelain"]), "");

        let before = head(&sb, &col);
        let err = fails(&sb, &col, &["git", "switch", "topic"]);
        assert!(err.contains(told), "{err}");
        assert_eq!(head(&sb, &col), before);
        let text = std::fs::read_to_string(col.join(mine)).unwrap();
        assert_eq!(text, "mine\n");
    }
}

/// Another program takes the config while the server works on the push.
#[cfg(unix)]
#[test]
fn a_push_whose_upstream_cannot_be_set_says_so() {
    let sb = Sandbox::new();
    let col = cloned(&sb);
    sb.git(&col, &["switch", "-q", "-c", "topic"]);
    local_commit(&sb, &col, "t.txt");
    let lock = col.join(".git/config.lock");
    let hook = format!("#!/bin/sh\n: > '{}'\n", lock.display());
    sb.fake_tool("origin.git/hooks", "post-receive", &hook);
    let args = ["git", "push", "--set-upstream", "origin"];
    let out = cli(&sb, &col).args(args).assert().code(0);
    assert_eq!(
        out_text(&out),
        "Pushed topic to origin/topic (new branch)\n"
    );
    let err = err_text(&out);
    let note = "note: topic was sent, but origin/topic could not be made its upstream: ";
    assert!(err.contains(note) && err.contains("config"), "{err}");
}

#[cfg(unix)]
#[test]
fn a_pull_names_a_file_it_could_not_remove() {
    use std::os::unix::fs::PermissionsExt as _;
    for json in [false, true] {
        let sb = Sandbox::new();
        let seed = sb.path().join("seed");
        let col = cloned(&sb);
        advance(&sb, "ro/gone.txt");
        cli(&sb, &col).args(["git", "pull"]).assert().code(0);
        sb.git(&seed, &["rm", "-q", "ro/gone.txt"]);
        let tip = advance(&sb, "c.txt");
        let mode = |m| {
            let mode = std::fs::Permissions::from_mode(m);
            std::fs::set_permissions(col.join("ro"), mode).unwrap();
        };
        mode(0o555);
        let args: &[&str] = if json {
            &["git", "pull", "--json"]
        } else {
            &["git", "pull"]
        };
        let out = cli(&sb, &col).args(args).assert();
        let refused = cli(&sb, &col).args(["git", "pull"]).assert();
        mode(0o755);
        let (said, noted) = (out_text(&out), err_text(&out));
        out.code(0);
        assert_eq!(head(&sb, &col), tip);
        let told =
            "ro/gone.txt was deleted or renamed by your team but could not be removed here: ";
        let done = " Everything else is up to date.";
        if json {
            let v: serde_json::Value = serde_json::from_str(&said).unwrap();
            let left = v["left"].as_str().unwrap();
            assert!(left.starts_with(told) && left.ends_with(done), "{v}");
        } else {
            assert!(said.starts_with("Fast-forwarded main to "), "{said}");
            assert!(noted.contains(&format!("note: {told}")), "{noted}");
            assert!(noted.contains(done), "{noted}");
        }
        // While the file is there, the next pull stops and says that it waits.
        let again = err_text(&refused);
        refused.code(3);
        let waits = "ro/gone.txt is not in the version you have checked out, but the old file could not be removed here: ";
        assert!(again.contains(&format!("error: {waits}")), "{again}");
        assert!(
            again.contains(" wait until it is gone.") && !again.contains(done),
            "{again}"
        );
        cli(&sb, &col).args(["git", "pull"]).assert().code(0);
        assert!(!col.join("ro").exists());
    }
}

#[cfg(unix)]
#[test]
fn a_switch_names_what_it_could_not_remove_or_write() {
    use std::os::unix::fs::PermissionsExt as _;
    let sb = Sandbox::new();
    let col = cloned(&sb);
    advance(&sb, "ro/gone.txt");
    cli(&sb, &col).args(["git", "pull"]).assert().code(0);
    let closed = |rel: &str, args: &[&str]| {
        let mode = |m| {
            let mode = std::fs::Permissions::from_mode(m);
            std::fs::set_permissions(col.join(rel), mode).unwrap();
        };
        mode(0o555);
        let out = cli(&sb, &col).args(args).assert();
        mode(0o755);
        out
    };
    // `b.txt` is new on the other branch, and the top folder takes no new file.
    let out = closed("", &["git", "switch", "origin/feature"]);
    let (said, noted) = (out_text(&out), err_text(&out));
    out.code(0);
    assert_eq!(said, "Switched to feature\n");
    let note = "note: The switch to feature is done, but not every file could be written here yet: b.txt. ";
    assert!(noted.contains(note), "{noted}");
    let out = closed("", &["git", "pull"]);
    let said = err_text(&out);
    out.code(3);
    let waits = "error: The last branch switch is done, but not every file could be written here yet: b.txt. ";
    assert!(said.contains(waits), "{said}");
    cli(&sb, &col)
        .args(["git", "switch", "main"])
        .assert()
        .code(0);
    assert_eq!(sb.git(&col, &["status", "--porcelain"]), "");

    let out = closed("ro", &["git", "switch", "feature"]);
    let (said, noted) = (out_text(&out), err_text(&out));
    out.code(0);
    assert_eq!(said, "Switched to feature\n");
    let note = "note: ro/gone.txt is not in the version you have checked out, but the old file";
    assert!(noted.contains(note), "{noted}");
}

/// A clone whose switch to `feature` lost `opencollection.yml` and could not write the new one, and
/// what that switch said. The folder is still closed. A hook does what a full disk does: the old
/// file is gone and the new one can't be made.
#[cfg(unix)]
fn lost_collection(sb: &Sandbox) -> (std::path::PathBuf, String) {
    let col = cloned(sb);
    let seed = sb.path().join("seed");
    sb.git(&seed, &["switch", "-q", "feature"]);
    write(&seed, "opencollection.yml", OTHER);
    sb.commit_all(&seed, "name");
    sb.git(&seed, &["push", "-q", "origin", "feature"]);
    sb.git(&col, &["fetch", "-q"]);
    let hook = "#!/bin/sh\nrm opencollection.yml\nchmod 555 .\n";
    sb.fake_tool("col/.git/hooks", "post-checkout", hook);
    let out = cli(sb, &col).args(["git", "switch", "feature"]).assert();
    std::fs::remove_file(col.join(".git/hooks/post-checkout")).unwrap();
    let noted = err_text(&out);
    out.code(0);
    assert!(!col.join("opencollection.yml").exists());
    (col, noted)
}

#[cfg(unix)]
const OTHER: &str = "opencollection: \"1.0.0\"\ninfo:\n  name: other\n";

#[cfg(unix)]
fn open_folder(folder: &Path) {
    set_mode(folder, 0o755);
}

#[cfg(unix)]
fn set_mode(folder: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(folder, std::fs::Permissions::from_mode(mode)).unwrap();
}

#[cfg(unix)]
#[test]
fn a_switch_does_not_say_that_the_branch_lacks_a_file_it_could_not_write() {
    let sb = Sandbox::new();
    let (col, noted) = lost_collection(&sb);
    open_folder(&col);
    assert!(!noted.contains("feature has no"), "{noted}");
    let gone = "note: there is no opencollection.yml at the collection root now.\n";
    assert!(noted.contains(gone), "{noted}");
    assert!(
        noted.contains("could be written here yet: opencollection.yml. "),
        "{noted}"
    );
}

#[cfg(unix)]
#[test]
fn a_switch_that_could_not_write_the_collection_file_is_finished_by_the_next_call() {
    let calls: [&[&str]; 3] = [
        &["git", "pull"],
        &["git", "commit", "--all", "-m", "mine"],
        &["git", "switch", "main"],
    ];
    for (args, by_flag) in calls.iter().flat_map(|args| [(args, false), (args, true)]) {
        let sb = Sandbox::new();
        let (col, _) = lost_collection(&sb);
        let run = || {
            let mut cmd = cli(&sb, if by_flag { sb.path() } else { &col });
            cmd.args(*args);
            if by_flag {
                cmd.args(["--collection", "col"]);
            }
            cmd.assert()
        };
        let out = run();
        open_folder(&col);
        let said = err_text(&out);
        out.code(3);
        let waits = "error: The last branch switch is done, but not every file could be written \
                     here yet: opencollection.yml. ";
        assert!(said.starts_with(waits), "{args:?}: {said}");
        assert!(!said.contains("--collection"), "{args:?}: {said}");

        let commits = args[1] == "commit";
        if commits {
            write(&col, "own.txt", "mine\n");
        }
        run().code(0);
        let shown = |rev: &str| sb.git(&col, &["show", &format!("{rev}:opencollection.yml")]);
        assert_eq!(shown("feature"), OTHER, "{args:?}");
        let now = std::fs::read_to_string(col.join("opencollection.yml")).unwrap();
        assert_eq!(now, shown("HEAD"), "{args:?}");
        if commits {
            let names = sb.git(&col, &["show", "--name-only", "--format=", "HEAD"]);
            assert_eq!(names, "own.txt\n");
        }
    }
}

// A folder further up is a collection too, in a repository of its own.
#[cfg(unix)]
#[test]
fn a_waiting_switch_never_sends_a_command_to_the_collection_around_it() {
    let calls: [&[&str]; 3] = [
        &["git", "pull"],
        &["git", "commit", "--all", "-m", "mine"],
        &["git", "switch", "main"],
    ];
    for args in calls {
        let sb = Sandbox::new();
        let (col, _) = lost_collection(&sb);
        sb.git(sb.path(), &["clone", "-q", "origin.git", "outer"]);
        let outer = sb.path().join("outer");
        sb.git(&outer, &["switch", "-q", "feature"]);
        write(&outer, ".git/info/exclude", "/inner/\n");
        // A commit would take this file, but it would also stop a pull or a switch by itself.
        let own = if args[1] == "commit" {
            "own.txt"
        } else {
            ".git/own"
        };
        write(&outer, own, "mine\n");
        let before = |rev: &str| sb.git(&outer, &["rev-parse", rev]);
        let state = || {
            let status = sb.git(&outer, &["status", "--porcelain", "--branch"]);
            (before("HEAD"), before("@{upstream}"), status)
        };
        let was = state();
        let inner = outer.join("inner");
        open_folder(&col);
        std::fs::rename(&col, &inner).unwrap();
        set_mode(&inner, 0o555);

        let out = cli(&sb, &inner).args(args).assert();
        open_folder(&inner);
        assert_eq!(state(), was, "{args:?}");
        let said = err_text(&out);
        out.code(3);
        let waits = "error: The last branch switch is done, but not every file could be written \
                     here yet: opencollection.yml. ";
        assert!(said.starts_with(waits), "{args:?}: {said}");

        write(
            &inner,
            if args[1] == "commit" {
                "in.txt"
            } else {
                ".git/in"
            },
            "in\n",
        );
        cli(&sb, &inner).args(args).assert().code(0);
        assert_eq!(state(), was, "{args:?}");
        assert_eq!(
            sb.git(&inner, &["show", "feature:opencollection.yml"]),
            OTHER
        );
        assert_eq!(sb.git(&inner, &["status", "--porcelain"]), "", "{args:?}");
    }
}

// The folder of the collection that the person names is gone too. Git itself refuses a switch that
// can't make a folder, so a hook takes it away.
#[cfg(unix)]
#[test]
fn a_waiting_switch_is_finished_from_a_folder_that_is_gone() {
    let sb = Sandbox::new();
    let col = cloned(&sb);
    let seed = sb.path().join("seed");
    sb.git(&seed, &["switch", "-q", "feature"]);
    write(&seed, "teams/api/opencollection.yml", OTHER);
    sb.commit_all(&seed, "api");
    sb.git(&seed, &["push", "-q", "origin", "feature"]);
    sb.git(&col, &["fetch", "-q"]);
    let pull = ["git", "pull", "--collection", "col/teams/api"];

    // Nothing waits yet, so the folder is only missing.
    let said = fails(&sb, sb.path(), &pull);
    assert!(said.starts_with("error: cannot open "), "{said}");

    let hook = "#!/bin/sh\nrm -r teams\nchmod 555 .\n";
    sb.fake_tool("col/.git/hooks", "post-checkout", hook);
    let switched = cli(&sb, &col).args(["git", "switch", "feature"]).assert();
    std::fs::remove_file(col.join(".git/hooks/post-checkout")).unwrap();
    let waiting = cli(&sb, sb.path()).args(pull).assert();
    open_folder(&col);
    switched.code(0);
    let said = err_text(&waiting);
    waiting.code(3);
    assert!(
        said.starts_with("error: The last branch switch is done, "),
        "{said}"
    );
    assert!(said.contains("teams/api/opencollection.yml"), "{said}");

    cli(&sb, sb.path()).args(pull).assert().code(0);
    let now = std::fs::read_to_string(col.join("teams/api/opencollection.yml")).unwrap();
    assert_eq!(now, OTHER);
    assert_eq!(sb.git(&col, &["status", "--porcelain"]), "");
}

// Somebody deleted the file themselves, so nothing brings it back.
#[test]
fn a_missing_collection_file_is_only_named_when_no_switch_waits() {
    let sb = Sandbox::new();
    let col = cloned(&sb);
    std::fs::remove_file(col.join("opencollection.yml")).unwrap();
    let calls: [&[&str]; 3] = [
        &["git", "pull"],
        &["git", "commit", "--all", "-m", "mine"],
        &["git", "switch", "feature"],
    ];
    for args in calls {
        let said = fails(&sb, &col, args);
        assert!(
            said.starts_with("error: no opencollection.yml in "),
            "{said}"
        );
        let hint = "; pass the collection with --collection <DIR>\n";
        assert!(said.ends_with(hint), "{said}");
        let status = sb.git(&col, &["status", "--porcelain"]);
        assert_eq!(status, " D opencollection.yml\n");
    }
}
