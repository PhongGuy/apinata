#![cfg_attr(not(target_os = "linux"), allow(dead_code, unused_imports))]

use crate::cli_git_clone::{cli, cloned, err_text};
use crate::cli_git_sync::{advance, fails, head, local_commit};
use crate::common;
use crate::git_support::{SCRUBBED, Sandbox, path_with, real_git, write};

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

/// A git whose call holding ` <word> ` runs `script`; every other call is the real git.
#[cfg(unix)]
fn fake_on(sb: &Sandbox, word: &str, script: &str) -> PathBuf {
    let body = format!(
        "#!/bin/sh\ndir=${{0%/*}}\ncase \"$*\" in *\" {word} \"*) {script} ;; esac\nexec '{}' \"$@\"\n",
        real_git().display()
    );
    sb.fake_git("fake", &body)
}

/// Hangs on a grandchild whose pid lands in `$dir/pid`.
#[cfg(target_os = "linux")]
const HANG: &str =
    "sleep 60 & echo $! > \"$dir/pid.tmp\"; mv \"$dir/pid.tmp\" \"$dir/pid\"; wait; exit 1";

/// Run `apinata <args>` in `col` with `bin` first on PATH, send SIGINT once `marker` exists,
/// and return the exit code and stderr.
#[cfg(target_os = "linux")]
fn interrupted(
    sb: &Sandbox,
    col: &Path,
    args: &[&str],
    bin: &Path,
    marker: &Path,
) -> (Option<i32>, String) {
    let mut cmd = common::apinata_std();
    cmd.args(args).current_dir(col).envs(sb.env());
    for name in SCRUBBED.into_iter().chain(["GIT_SSH", "GIT_SSH_COMMAND"]) {
        cmd.env_remove(name);
    }
    let child = cmd
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("PATH", path_with(bin))
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn");
    let seen = (0..250).any(|_| {
        std::thread::sleep(Duration::from_millis(20));
        marker.exists()
    });
    let id = child.id().to_string();
    assert!(
        Command::new("kill")
            .args(["-INT", &id])
            .status()
            .unwrap()
            .success()
    );
    let out = child.wait_with_output().unwrap();
    assert!(seen, "{} never appeared", marker.display());
    (
        out.status.code(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn diverged_pull_and_rejected_push_say_what_to_run() {
    let sb = Sandbox::new();
    let col = cloned(&sb);
    local_commit(&sb, &col, "d.txt");
    let before = head(&sb, &col);
    advance(&sb, "c.txt");
    let err = fails(&sb, &col, &["git", "pull"]);
    assert!(
        err.contains("diverged") && err.contains("merge or rebase in a terminal"),
        "{err}"
    );
    assert_eq!(head(&sb, &col), before);
    let err = fails(&sb, &col, &["git", "push"]);
    assert!(
        err.contains("rejected") && err.contains("run apinata git pull first"),
        "{err}"
    );
}

#[cfg(unix)]
#[test]
fn a_hook_rejection_shows_the_remote_lines_without_the_pull_hint() {
    let sb = Sandbox::new();
    let col = cloned(&sb);
    local_commit(&sb, &col, "d.txt");
    sb.fake_tool(
        "origin.git/hooks",
        "pre-receive",
        "#!/bin/sh\necho 'nope from hook' >&2\nexit 1\n",
    );
    let err = fails(&sb, &col, &["git", "push"]);
    assert!(
        err.contains("remote: nope from hook") && !err.contains("apinata git pull"),
        "{err}"
    );
}

#[test]
fn push_without_or_with_a_gone_upstream_names_set_upstream() {
    let sb = Sandbox::new();
    let col = cloned(&sb);
    sb.git(&col, &["switch", "-q", "-c", "topic"]);
    let err = fails(&sb, &col, &["git", "push"]);
    assert!(
        err.contains("--set-upstream <REMOTE> to publish topic"),
        "{err}"
    );
    sb.git(
        &col,
        &["switch", "-q", "--track", "-c", "work", "origin/feature"],
    );
    sb.git(
        &sb.path().join("seed"),
        &["push", "-q", "origin", ":feature"],
    );
    sb.git(&col, &["fetch", "-q", "--prune", "origin"]);
    let err = fails(&sb, &col, &["git", "push"]);
    assert!(
        err.contains("--set-upstream <REMOTE> to re-create origin/feature"),
        "{err}"
    );
}

#[cfg(unix)]
#[test]
fn a_partial_pull_gives_the_recovery() {
    let sb = Sandbox::new();
    let col = cloned(&sb);
    advance(&sb, "c.txt");
    let held = col.join(".git/refs/heads/main.lock");
    let bin = fake_on(&sb, "merge", &format!(": > '{}'", held.display()));
    let out = cli(&sb, &col)
        .env("PATH", path_with(&bin))
        .args(["git", "pull"])
        .assert()
        .code(3);
    assert!(
        err_text(&out).contains("git reset --merge HEAD"),
        "{}",
        err_text(&out)
    );
    assert!(held.exists());
}

#[cfg(unix)]
#[test]
fn an_auth_failure_gets_the_credential_hint() {
    let sb = Sandbox::new();
    let col = cloned(&sb);
    sb.git(&col, &["remote", "set-url", "origin", "ssh://fake/x.git"]);
    let bin = sb.fake_tool(
        "sshbin",
        "ssh",
        "#!/bin/sh\necho 'Permission denied (publickey).' >&2\nexit 255\n",
    );
    for cmd in ["pull", "push"] {
        let out = cli(&sb, &col)
            .env("PATH", path_with(&bin))
            .args(["git", cmd])
            .assert()
            .code(3);
        assert!(
            err_text(&out).contains("credential helper or ssh-agent"),
            "{cmd}: {}",
            err_text(&out)
        );
    }
}

#[cfg(unix)]
#[test]
fn a_file_git_cannot_replace_gets_no_word_about_credentials() {
    use std::os::unix::fs::PermissionsExt as _;
    let sb = Sandbox::new();
    let col = cloned(&sb);
    advance(&sb, "ro/list.txt");
    cli(&sb, &col).args(["git", "pull"]).assert().code(0);
    let seed = sb.path().join("seed");
    write(&seed, "ro/list.txt", "new\n");
    // Git only gives up a switch over a folder it cannot make; an old file alone does not stop it.
    write(&seed, "ro/sub/new.txt", "new\n");
    sb.commit_all(&seed, "change");
    sb.git(&seed, &["push", "-q", "origin", "main", "main:other"]);
    cli(&sb, &col)
        .args(["git", "branches", "--fetch"])
        .assert()
        .code(0);

    let mode = |mode| {
        let mode = std::fs::Permissions::from_mode(mode);
        std::fs::set_permissions(col.join("ro"), mode).unwrap();
    };
    mode(0o555);
    let runs = [["git", "pull", "--json"], ["git", "switch", "other"]]
        .map(|args| cli(&sb, &col).args(args).assert());
    mode(0o755);
    for out in runs {
        let err = err_text(&out.code(3));
        assert!(
            err.contains("unable to unlink old 'ro/list.txt': Permission denied"),
            "{err}"
        );
        assert!(
            err.contains(
                "hint: make the folder writable or close the program that uses the file, then \
                 try again."
            ),
            "{err}"
        );
        assert!(!err.contains("credential"), "{err}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn ctrl_c_during_the_fetch_or_the_push_exits_130() {
    for (cmd, word, note) in [("pull", "fetch", false), ("push", "push", true)] {
        let sb = Sandbox::new();
        let col = cloned(&sb);
        local_commit(&sb, &col, "d.txt");
        let before = head(&sb, &col);
        let bin = fake_on(&sb, word, HANG);
        let (code, err) = interrupted(&sb, &col, &["git", cmd], &bin, &bin.join("pid"));
        assert_eq!(code, Some(130), "{cmd}: {err}");
        assert_eq!(
            err.contains("may already have reached the remote"),
            note,
            "{cmd}: {err}"
        );
        assert_eq!(head(&sb, &col), before);
        let pid: u32 = std::fs::read_to_string(bin.join("pid"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        assert!(crate::git_support::wait_gone(pid), "{cmd}");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_killed_push_that_left_a_lock_is_busy_with_the_note() {
    let sb = Sandbox::new();
    let col = cloned(&sb);
    local_commit(&sb, &col, "d.txt");
    let lock = col.join(".git/refs/remotes/origin/main.lock");
    let script = format!(
        "trap '' TERM; mkdir -p '{}'; : > '{}'; : > \"$dir/started\"; sleep 30; exit 1",
        lock.parent().unwrap().display(),
        lock.display()
    );
    let bin = fake_on(&sb, "push", &script);
    let (code, err) = interrupted(&sb, &col, &["git", "push"], &bin, &bin.join("started"));
    assert_eq!(code, Some(3), "{err}");
    assert!(
        err.contains("git is busy")
            && err.contains("note: the push may already have reached the remote"),
        "{err}"
    );
    assert!(lock.exists());
}

#[cfg(target_os = "linux")]
#[test]
fn ctrl_c_after_the_fast_forward_started_still_pulls_with_a_note() {
    let sb = Sandbox::new();
    let col = cloned(&sb);
    let tip = advance(&sb, "c.txt");
    let bin = sb.fake_git(
        "fake",
        &format!(
            "#!/bin/sh\ndir=${{0%/*}}\ncase \"$*\" in *\" merge \"*) : > \"$dir/merging\"; sleep 1 ;; esac\nexec '{}' \"$@\"\n",
            real_git().display()
        ),
    );
    let (code, err) = interrupted(&sb, &col, &["git", "pull"], &bin, &bin.join("merging"));
    assert_eq!(code, Some(0), "{err}");
    assert!(
        err.contains("Ctrl+C came after the fast-forward had started; it finished"),
        "{err}"
    );
    assert_eq!(head(&sb, &col), tip);
}

#[cfg(target_os = "linux")]
#[test]
fn ctrl_c_after_the_fetch_of_an_up_to_date_pull_gives_no_fast_forward_note() {
    let sb = Sandbox::new();
    let col = cloned(&sb);
    let before = head(&sb, &col);
    let bin = fake_on(&sb, "rev-list", ": > \"$dir/counting\"; sleep 1");
    let (code, err) = interrupted(&sb, &col, &["git", "pull"], &bin, &bin.join("counting"));
    assert_eq!(code, Some(0), "{err}");
    assert!(!err.contains("fast-forward had started"), "{err}");
    assert_eq!(head(&sb, &col), before);
}

#[test]
fn a_replaced_history_is_explained_and_its_command_works() {
    let sb = Sandbox::new();
    let col = cloned(&sb);
    advance(&sb, "secret.txt");
    cli(&sb, &col).args(["git", "pull"]).assert().code(0);
    local_commit(&sb, &col, "mine.txt");
    let before = head(&sb, &col);
    let seed = sb.path().join("seed");
    sb.git(&seed, &["reset", "-q", "--hard", "HEAD~1"]);
    sb.git(&seed, &["push", "-q", "--force", "origin", "main"]);
    let start = "Your team replaced the history of main. Nothing was changed or sent.";
    let mut said = String::new();
    for way in ["pull", "push"] {
        said = fails(&sb, &col, &["git", way]);
        assert!(said.contains(start), "{way}: {said}");
        assert_eq!(head(&sb, &col), before, "{way}");
    }
    let (_, command) = said.split_once("folder: git ").expect("the command");
    let args: Vec<&str> = command.lines().next().unwrap().split(' ').collect();
    sb.git(&col, &args);
    cli(&sb, &col).args(["git", "push"]).assert().code(0);
    let args = ["log", "--name-only", "main"];
    let names = sb.git(&sb.path().join("origin.git"), &args);
    assert!(names.contains("mine.txt"), "{names}");
    assert!(!names.contains("secret.txt"), "{names}");
}
