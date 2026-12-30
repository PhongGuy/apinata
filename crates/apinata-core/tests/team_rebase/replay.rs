//! A pull that is refused, stopped or killed while files move, against a real origin.

#[cfg(unix)]
use super::case_pairs::there_and_back;
use super::half_done::{MOVE, NEW, OLD, half, marked, plain, snapshot, text};
use super::*;
use crate::common;
use crate::git_support::{SCRUBBED, path_with, real_git};
use crate::git_sync::wrapped;

use std::io::Write as _;
use std::process::{Command, Stdio};

use apinata_core::{CommitError, GitError, GitOptions, commit_all};

fn copies(sb: &Sandbox) -> PathBuf {
    sb.path().join("copies")
}

fn pull_with(sb: &Sandbox, col: &Path, opts: &GitOptions) -> Result<RebasePulled, SyncError> {
    rebase_pull(col, &copies(sb), &CancelFlag::new(), opts)
}

/// Still at `local`, nothing half done and nothing for the driver to commit.
fn untouched(sb: &Sandbox, col: &Path, local: &str) {
    assert_eq!(rev(sb, col, "HEAD"), local);
    assert!(
        clean(sb, col),
        "{}",
        sb.git(col, &["status", "--porcelain"])
    );
    assert!(!marked(sb, col));
    assert!(commit_all(col, "m", &sb.options()).unwrap().is_none());
}

#[cfg(unix)]
#[test]
fn a_read_only_folder_in_the_tree_loses_nothing() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[("ro/f", Some(OLD)), ("b.txt", Some(OLD))]);
    let local = edit(&sb, &col, &[("c.txt", Some("mine\n"))]);
    let tip = teammate(&sb, &[("ro/f", Some(NEW)), ("b.txt", Some(NEW))]);
    let guard = common::ModeGuard::set(col.join("ro"), 0o555);
    let got = pull(&sb, &col, &copies(&sb));
    assert!(matches!(got, Err(SyncError::Failed { .. })), "{got:?}");
    untouched(&sb, &col, &local);
    assert_eq!(text(&col, "c.txt"), "mine\n");
    guard.restore();
    let got = pull(&sb, &col, &copies(&sb)).unwrap();
    assert!(
        matches!(got, RebasePulled::Rebased { unpushed: 1, .. }),
        "{got:?}"
    );
    assert_eq!(rev(&sb, &col, "HEAD^"), tip);
    assert_eq!(
        (text(&col, "ro/f"), text(&col, "c.txt")),
        (NEW.into(), "mine\n".into())
    );
}

#[cfg(unix)]
#[test]
fn a_read_only_folder_during_a_fast_forward_blocks_nothing() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[("ro/f", Some(OLD)), ("b.txt", Some(OLD))]);
    let local = rev(&sb, &col, "HEAD");
    let tip = teammate(&sb, &[("ro/f", Some(NEW)), ("b.txt", Some(NEW))]);
    let guard = common::ModeGuard::set(col.join("ro"), 0o555);
    let got = pull(&sb, &col, &copies(&sb));
    assert!(matches!(got, Err(SyncError::Failed { .. })), "{got:?}");
    untouched(&sb, &col, &local);
    guard.restore();
    let got = pull(&sb, &col, &copies(&sb)).unwrap();
    assert_eq!(got, RebasePulled::FastForwarded { to: tip });
}

#[cfg(unix)]
#[test]
fn a_git_without_update_refs_can_pull() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[]);
    edit(&sb, &col, &[("c.txt", Some("c\n"))]);
    let tip = teammate(&sb, &[("x.txt", Some("x\n"))]);
    let body = format!(
        "#!/bin/sh\ncase \"$*\" in *--no-update-refs*)\n\
         echo \"error: unknown option 'no-update-refs'\" >&2; exit 129 ;; esac\nexec '{}' \"$@\"\n",
        real_git().display()
    );
    let bin = sb.fake_git("old", &body);
    let opts = sb.options().env("PATH", path_with(&bin));
    let got = pull_with(&sb, &col, &opts).unwrap();
    assert!(
        matches!(got, RebasePulled::Rebased { unpushed: 1, .. }),
        "{got:?}"
    );
    assert_eq!(rev(&sb, &col, "HEAD^"), tip);
}

/// Options whose git may write only small files while it moves the user's, after shell `first`.
#[cfg(unix)]
fn small_files(sb: &Sandbox, first: &str) -> GitOptions {
    let body = format!(
        "#!/bin/sh\ncase \"$*\" in *' --ff-only '*|*' --keep '*)\n\
         {first}ulimit -c 0; ulimit -f 100 ;; esac\nexec '{}' \"$@\"\n",
        real_git().display()
    );
    let bin = sb.fake_git("small", &body);
    sb.options().env("PATH", path_with(&bin))
}

/// A clone behind by one commit that changes a big file.
#[cfg(unix)]
fn big_change(sb: &Sandbox) -> (PathBuf, String, String) {
    let (old, new) = ("a".repeat(200_000), "b".repeat(200_000));
    let col = base_with(sb, &[("big.txt", Some(&old)), ("b.txt", Some(OLD))]);
    let local = rev(sb, &col, "HEAD");
    let tip = teammate(sb, &[("big.txt", Some(&new)), ("b.txt", Some(NEW))]);
    (col, local, tip)
}

#[cfg(unix)]
#[test]
fn a_fast_forward_cut_short_is_undone() {
    let sb = Sandbox::new();
    let (col, local, tip) = big_change(&sb);
    // Ignoring the signal turns the limit into a write error, as on a full disk.
    let got = pull_with(&sb, &col, &small_files(&sb, "trap '' XFSZ; "));
    assert!(matches!(got, Err(SyncError::Failed { .. })), "{got:?}");
    assert!(!col.join(".git/index.lock").exists());
    untouched(&sb, &col, &local);
    let got = pull(&sb, &col, &copies(&sb)).unwrap();
    assert_eq!(got, RebasePulled::FastForwarded { to: tip });
}

#[cfg(unix)]
#[test]
fn a_killed_move_is_undone() {
    let sb = Sandbox::new();
    let (col, local, tip) = big_change(&sb);
    let got = pull_with(&sb, &col, &small_files(&sb, ""));
    let Err(SyncError::Failed { stderr }) = got else {
        panic!("git was killed: {got:?}");
    };
    assert!(stderr.starts_with("git was stopped by signal "), "{stderr}");
    let lock = col.join(".git/index.lock");
    assert!(lock.exists());
    let got = commit_all(&col, "m", &sb.options());
    let Err(CommitError::Git(GitError::Unfinished(told))) = got else {
        panic!("the lock is still there: {got:?}");
    };
    assert!(told.contains("index.lock is still there"), "{told}");
    fs::remove_file(lock).unwrap();
    assert!(commit_all(&col, "m", &sb.options()).unwrap().is_none());
    untouched(&sb, &col, &local);
    let got = pull(&sb, &col, &copies(&sb)).unwrap();
    assert_eq!(got, RebasePulled::FastForwarded { to: tip });
}

#[cfg(unix)]
#[test]
fn a_branch_move_refused_once_is_repeated_without_loss() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[("b.txt", Some(OLD))]);
    let local = rev(&sb, &col, "HEAD");
    let tip = teammate(&sb, &[("b.txt", Some(NEW))]);
    let once = sb.path().join("once");
    let hook = format!(
        "#!/bin/sh\n[ \"$1\" = prepared ] || exit 0\ngrep -q refs/heads/main || exit 0\n\
         [ -e '{0}' ] && exit 0\n: > '{0}'\nexit 1\n",
        once.display()
    );
    sb.fake_tool("dest/col/.git/hooks", "reference-transaction", &hook);
    let got = pull(&sb, &col, &copies(&sb));
    assert!(matches!(got, Err(SyncError::Failed { .. })), "{got:?}");
    untouched(&sb, &col, &local);
    assert_eq!(text(&col, "b.txt"), OLD);
    let got = pull(&sb, &col, &copies(&sb)).unwrap();
    assert_eq!(got, RebasePulled::FastForwarded { to: tip });
}

/// Git's stdout for `args` in `repo`, with `input` on stdin.
fn git_with(sb: &Sandbox, repo: &Path, args: &[&str], input: &str) -> String {
    let mut cmd = Command::new("git");
    cmd.args(args).current_dir(repo).envs(sb.env());
    for name in SCRUBBED {
        cmd.env_remove(name);
    }
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped());
    let mut child = cmd.spawn().unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "git {args:?}");
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

#[test]
fn a_target_git_cannot_check_out_leaves_no_ref() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[]);
    let local = rev(&sb, &col, "HEAD");
    let seed = sb.path().join("seed");
    sb.git(&seed, &["switch", "-q", "main"]);
    let blob = rev(&sb, &seed, "HEAD:a.txt");
    let tree = sb.git(&seed, &["ls-tree", "HEAD"]);
    let lines = format!("{tree}100644 blob {blob}\tgit~1\n");
    let tree = git_with(&sb, &seed, &["mktree"], &lines);
    let bad = sb.git(&seed, &["commit-tree", &tree, "-p", "HEAD", "-m", "bad"]);
    let to = format!("{}:refs/heads/main", bad.trim());
    sb.git(&seed, &["push", "-q", "origin", &to]);
    let got = pull(&sb, &col, &copies(&sb));
    assert!(matches!(got, Err(SyncError::Failed { .. })), "{got:?}");
    untouched(&sb, &col, &local);
    write(&col, "later.txt", "later\n");
    assert!(commit_all(&col, "m", &sb.options()).unwrap().is_some());
}

#[test]
fn a_file_deleted_upstream_after_a_half_done_move_stays_deleted() {
    let sb = Sandbox::new();
    let h = plain(&sb);
    // The move had written the added file; the teammate has deleted it since.
    write(&h.col, "new/deep.yml", "added file\n");
    let tip = teammate(&sb, &[("new/deep.yml", None)]);
    commit_all(&h.col, "m", &sb.options()).unwrap();
    let got = pull(&sb, &h.col, &copies(&sb)).unwrap();
    assert_eq!(got, RebasePulled::FastForwarded { to: tip });
    assert!(!h.col.join("new").exists());
    assert_eq!(text(&h.col, "f/r.yml"), NEW);
}

#[test]
fn a_half_done_move_is_settled_by_the_next_pull() {
    let sb = Sandbox::new();
    let h = half(&sb, |c| write(c, "r.yml", OLD), |c| write(c, "r.yml", NEW));
    write(&h.col, "r.yml", "new te");
    let got = pull(&sb, &h.col, &copies(&sb)).unwrap();
    assert_eq!(got, RebasePulled::FastForwarded { to: h.target });
    assert_eq!(text(&h.col, "r.yml"), NEW);
    assert!(sb.git(&h.col, &["for-each-ref", MOVE]).is_empty());
}

#[test]
fn a_pull_leaves_the_users_worktrees_and_config_alone() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[]);
    edit(&sb, &col, &[("c.txt", Some("c\n"))]);
    teammate(&sb, &[("x.txt", Some("x\n"))]);
    let own = sb.path().join("own");
    let add = ["worktree", "add", "-q", "--detach", own.to_str().unwrap()];
    sb.git(&col, &add);
    // One the user keeps on a drive that is not there now.
    let away = sb.path().join("away");
    let add = ["worktree", "add", "-q", "--detach", away.to_str().unwrap()];
    sb.git(&col, &add);
    fs::remove_dir_all(&away).unwrap();
    sb.git(&col, &["config", "worktree.useRelativePaths", "true"]);
    let list = || {
        let all = sb.git(&col, &["worktree", "list", "--porcelain"]);
        let own = all.lines().filter(|l| l.starts_with("worktree "));
        own.map(str::to_owned).collect::<Vec<_>>()
    };
    let (config, trees) = (text(&col, ".git/config"), list());
    let got = pull(&sb, &col, &copies(&sb)).unwrap();
    assert!(matches!(got, RebasePulled::Rebased { .. }), "{got:?}");
    assert_eq!(text(&col, ".git/config"), config);
    assert_eq!((list(), trees.len()), (trees, 3));
    assert_eq!(text(&own, "a.txt"), "a\n");
}

#[test]
fn submodules_stay_put() {
    let sb = Sandbox::new();
    let lib = sb.repo("lib");
    write(&lib, "s", "one\n");
    sb.commit_all(&lib, "one");
    let col = cloned(&sb);
    let url = lib.to_str().unwrap();
    let allow = ["-c", "protocol.file.allow=always"];
    let add = [&allow[..], &["submodule", "add", "-q", url, "m"]].concat();
    sb.git(&col, &add);
    write(&col, "b.txt", OLD);
    sb.commit_all(&col, "base");
    let local = rev(&sb, &col, "HEAD");
    write(&lib, "s", "two\n");
    sb.commit_all(&lib, "two");
    sb.git(&col.join("m"), &["pull", "-q"]);
    write(&col, "b.txt", NEW);
    sb.commit_all(&col, "target");
    let target = rev(&sb, &col, "HEAD");
    sb.git(&col, &["push", "-q", "origin", "main"]);
    sb.git(&col, &["reset", "-q", "--hard", &local]);
    sb.git(&col.join("m"), &["reset", "-q", "--hard", "HEAD^"]);
    sb.git(&col.join("m"), &["switch", "-q", "-c", "work"]);
    sb.git(&col, &["config", "submodule.recurse", "true"]);
    let at = rev(&sb, &col.join("m"), "HEAD");
    let got = pull(&sb, &col, &copies(&sb)).unwrap();
    assert_eq!(got, RebasePulled::FastForwarded { to: target });
    assert_eq!(text(&col, "b.txt"), NEW);
    let branch = sb.git(&col.join("m"), &["symbolic-ref", "--short", "HEAD"]);
    assert_eq!(
        (branch.as_str(), rev(&sb, &col.join("m"), "HEAD")),
        ("work\n", at)
    );
}

#[cfg(unix)]
#[test]
fn a_save_during_the_replay_survives() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[("b.txt", Some(OLD))]);
    let local = edit(&sb, &col, &[("c.txt", Some("c\n"))]);
    teammate(&sb, &[("b.txt", Some(NEW))]);
    let save = format!("echo saved > '{}'", col.join("b.txt").display());
    let (opts, _) = wrapped(&sb, "saving", "rebase", &save, "");
    let got = pull_with(&sb, &col, &opts);
    assert!(matches!(got, Err(SyncError::Dirty)), "{got:?}");
    assert_eq!(rev(&sb, &col, "HEAD"), local);
    assert_eq!(text(&col, "b.txt"), "saved\n");
    assert!(!marked(&sb, &col));
}

// The merge bases are asked for after the pull looked at the files, so a save made there is newer
// than every check but the one right before the copies.
#[cfg(unix)]
#[test]
fn a_save_before_the_fallback_resets_is_kept() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[("b.txt", Some(OLD)), ("n.txt", Some("n\n"))]);
    let local = edit(&sb, &col, &[("b.txt", Some("mine\n"))]);
    teammate(&sb, &[("b.txt", Some("theirs\n"))]);
    let save = format!("echo saved > '{}'", col.join("n.txt").display());
    let (opts, _) = wrapped(&sb, "saving", "merge-base", &save, "");
    let got = pull_with(&sb, &col, &opts);
    assert!(matches!(got, Err(SyncError::Dirty)), "{got:?}");
    assert_eq!(rev(&sb, &col, "HEAD"), local);
    assert_eq!(
        (text(&col, "n.txt"), text(&col, "b.txt")),
        ("saved\n".into(), "mine\n".into())
    );
}

#[test]
fn a_fast_forward_still_checks_signatures_when_asked_to() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[]);
    let local = rev(&sb, &col, "HEAD");
    teammate(&sb, &[("x.txt", Some("x\n"))]);
    sb.git(&col, &["config", "merge.verifySignatures", "true"]);
    let got = pull(&sb, &col, &copies(&sb));
    assert!(
        matches!(&got, Err(SyncError::Failed { stderr }) if stderr.contains("signature")),
        "{got:?}"
    );
    untouched(&sb, &col, &local);
}

/// The real git, for the lines of a wrapper.
#[cfg(unix)]
fn real() -> String {
    format!("'{}'", real_git().display())
}

// The ref is made between the two looks at HEAD, so the other window finishes in between.
#[cfg(unix)]
#[test]
fn another_window_that_finishes_first_is_no_edit() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[]);
    let tip = teammate(&sb, &[("x.txt", Some("x\n"))]);
    let other = format!("{} merge -q --ff-only origin/main", real());
    let (opts, _) = wrapped(&sb, "other", "commit-tree", &other, "");
    assert_eq!(pull_with(&sb, &col, &opts).unwrap(), RebasePulled::UpToDate);
    assert_eq!(rev(&sb, &col, "HEAD"), tip);
    untouched(&sb, &col, &tip);
}

#[cfg(unix)]
#[test]
fn another_window_at_a_newer_tip_is_followed() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[]);
    teammate(&sb, &[("x.txt", Some("x\n"))]);
    let seed = sb.path().join("seed");
    let newer = edit(&sb, &seed, &[("y.txt", Some("y\n"))]);
    let git = real();
    let other = format!(
        "{git} -C '{}' push -q origin main; {git} pull -q --ff-only",
        seed.display()
    );
    let (opts, _) = wrapped(&sb, "other", "commit-tree", &other, "");
    pull_with(&sb, &col, &opts).unwrap();
    assert_eq!(text(&col, "y.txt"), "y\n");
    untouched(&sb, &col, &newer);
}

#[cfg(unix)]
#[test]
fn a_branch_that_keeps_moving_ends_the_pull_after_one_repeat() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[]);
    teammate(&sb, &[("x.txt", Some("x\n"))]);
    let other = format!("{} commit -q --allow-empty -m other", real());
    let (opts, log) = wrapped(&sb, "other", "commit-tree", &other, "");
    let got = pull_with(&sb, &col, &opts);
    let told = "Another program keeps moving this branch. Try again in a moment.";
    assert!(
        matches!(&got, Err(SyncError::Failed { stderr }) if stderr == told),
        "{got:?}"
    );
    let tries = fs::read_to_string(log).unwrap();
    assert_eq!(tries.matches(" commit-tree ").count(), 2, "{tries}");
    assert!(clean(&sb, &col) && !marked(&sb, &col));
}

#[test]
fn an_edit_git_does_not_look_at_is_kept_and_named() {
    for flag in ["--assume-unchanged", "--skip-worktree"] {
        let sb = Sandbox::new();
        let col = base_with(&sb, &[("e.txt", Some("public\n"))]);
        let local = rev(&sb, &col, "HEAD");
        teammate(&sb, &[("e.txt", Some("changed\n"))]);
        sb.git(&col, &["update-index", flag, "e.txt"]);
        write(&col, "e.txt", "PRIVATE\n");
        let got = pull(&sb, &col, &copies(&sb));
        assert!(
            matches!(&got, Err(SyncError::Failed { stderr }) if stderr.contains("'e.txt'")),
            "{flag}: {got:?}"
        );
        assert_eq!(text(&col, "e.txt"), "PRIVATE\n", "{flag}");
        untouched(&sb, &col, &local);
    }
}

/// My unpushed `c.txt` against a teammate's `b.txt`, which apply cleanly, and the wrapper that
/// runs `lines` before every git call named `on`.
#[cfg(unix)]
fn beside_an_open_merge(sb: &Sandbox, on: &str, lines: &str) -> (PathBuf, GitOptions) {
    let col = base_with(sb, &[("b.txt", Some("base\n"))]);
    sb.git(&col, &["switch", "-q", "-c", "side"]);
    edit(sb, &col, &[("b.txt", Some("side one\n"))]);
    edit(sb, &col, &[("b.txt", Some("side two\n"))]);
    sb.git(&col, &["switch", "-q", "main"]);
    edit(sb, &col, &[("c.txt", Some("c\n"))]);
    teammate(sb, &[("b.txt", Some("theirs\n"))]);
    let (opts, _) = wrapped(sb, "merging", on, lines, "");
    (col, opts)
}

#[cfg(unix)]
#[test]
fn a_merge_opened_during_a_pull_is_left_alone() {
    // Before the last look at HEAD, and after it.
    for (on, sees) in [("update-index", true), ("reset", false)] {
        let sb = Sandbox::new();
        let merge = format!("{} merge -q --no-commit origin/main", real());
        let (col, opts) = beside_an_open_merge(&sb, on, &merge);
        let local = rev(&sb, &col, "HEAD");
        let got = pull_with(&sb, &col, &opts);
        let told = "A merge is still open here. Finish or abort it, then try again.";
        match &got {
            Err(SyncError::Failed { stderr }) if sees => assert_eq!(stderr, told, "{on}"),
            Err(SyncError::Dirty) if !sees => {}
            other => panic!("{on}: {other:?}"),
        }
        assert!(col.join(".git/MERGE_HEAD").exists(), "{on}");
        assert_eq!(text(&col, "b.txt"), "theirs\n", "{on}");
        assert_eq!(
            sb.git(&col, &["diff", "--cached", "--name-only"]),
            "b.txt\n"
        );
        assert!(!marked(&sb, &col), "{on}");
        sb.git(&col, &["merge", "--abort"]);
        assert_eq!(rev(&sb, &col, "HEAD"), local, "{on}");
        let got = pull(&sb, &col, &copies(&sb)).unwrap();
        assert!(
            matches!(got, RebasePulled::Rebased { unpushed: 1, .. }),
            "{on}: {got:?}"
        );
    }
}

#[cfg(unix)]
#[test]
fn conflicts_that_appear_during_a_pull_are_left_alone() {
    let sb = Sandbox::new();
    let conflict = format!("{} read-tree -i -m --aggressive side~1 HEAD side", real());
    let (col, opts) = beside_an_open_merge(&sb, "update-index", &conflict);
    let got = pull_with(&sb, &col, &opts);
    let told = "Some files still have conflicts from git. Resolve them, then try again.";
    assert!(
        matches!(&got, Err(SyncError::Failed { stderr }) if stderr == told),
        "{got:?}"
    );
    let open = sb.git(&col, &["ls-files", "-u"]);
    assert_eq!(open.lines().count(), 3, "{open}");
    assert!(!marked(&sb, &col));
}

#[cfg(unix)]
#[test]
fn a_new_file_that_status_was_told_to_hide_is_kept() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[("b.txt", Some(OLD))]);
    let local = edit(&sb, &col, &[("b.txt", Some("mine\n"))]);
    let theirs = [("b.txt", Some("theirs\n")), ("n.txt", Some("theirs\n"))];
    teammate(&sb, &theirs);
    sb.git(&col, &["config", "status.showUntrackedFiles", "no"]);
    let save = format!("echo saved > '{}'", col.join("n.txt").display());
    let (opts, _) = wrapped(&sb, "saving", "merge-base", &save, "");
    let got = pull_with(&sb, &col, &opts);
    assert!(matches!(got, Err(SyncError::Dirty)), "{got:?}");
    assert_eq!(rev(&sb, &col, "HEAD"), local);
    assert_eq!(text(&col, "n.txt"), "saved\n");
}

// Only Linux keeps such a name on every disk.
#[cfg(target_os = "linux")]
#[test]
fn a_repository_below_a_name_that_is_not_utf8_pulls() {
    use std::os::unix::ffi::OsStrExt as _;
    for by_hand in [false, true] {
        for below in ["", "f"] {
            let sb = Sandbox::new();
            let made = base_with(&sb, &[("f/r.yml", Some(OLD))]);
            let col = sb.path().join(std::ffi::OsStr::from_bytes(b"caf\xe9"));
            fs::rename(made, &col).unwrap();
            let tip = teammate(&sb, &[("f/r.yml", Some(NEW))]);
            let root = col.join(below);
            if by_hand {
                apinata_core::pull(&root, &CancelFlag::new(), &sb.options()).unwrap();
            } else {
                pull(&sb, &root, &copies(&sb)).unwrap();
            }
            assert_eq!(rev(&sb, &col, "HEAD"), tip, "by hand: {by_hand}, {below:?}");
            assert_eq!(text(&col, "f/r.yml"), NEW);
        }
    }
}

/// Shell that lets git write only small files; ignoring the signal makes it a write error.
#[cfg(unix)]
const SMALL: &str = "trap '' XFSZ; ulimit -c 0; ulimit -f 100";

/// Options whose git takes every commit for a signed one, and runs the shell `first` before it
/// moves files. The wrapper lies in the folder `dir`.
#[cfg(unix)]
pub(super) fn signed(sb: &Sandbox, dir: &str, first: &str) -> GitOptions {
    let git = real();
    let body = format!(
        "#!/bin/sh\ncase \"$*\" in *' --ff-only '*)\n{first}\n\
         exec {git} -c merge.verifySignatures=false \"$@\" ;; esac\nexec {git} \"$@\"\n"
    );
    let bin = sb.fake_git(dir, &body);
    sb.options().env("PATH", path_with(&bin))
}

#[cfg(unix)]
#[test]
fn a_signed_pull_cut_short_is_undone() {
    let sb = Sandbox::new();
    let (col, local, tip) = big_change(&sb);
    sb.git(&col, &["config", "merge.verifySignatures", "true"]);
    let got = pull_with(&sb, &col, &signed(&sb, "small", SMALL));
    assert!(matches!(got, Err(SyncError::Failed { .. })), "{got:?}");
    untouched(&sb, &col, &local);
    let got = pull_with(&sb, &col, &signed(&sb, "whole", ":")).unwrap();
    assert_eq!(got, RebasePulled::FastForwarded { to: tip });
}

#[cfg(unix)]
#[test]
fn a_manual_pull_cut_short_is_undone() {
    let sb = Sandbox::new();
    let (col, local, tip) = big_change(&sb);
    let small = small_files(&sb, "trap '' XFSZ; ");
    let got = apinata_core::pull(&col, &CancelFlag::new(), &small);
    assert!(matches!(got, Err(SyncError::Failed { .. })), "{got:?}");
    untouched(&sb, &col, &local);
    let got = apinata_core::pull(&col, &CancelFlag::new(), &sb.options()).unwrap();
    assert_eq!((got.from, got.to), (local, tip));
}

#[cfg(unix)]
fn squash(sb: &Sandbox, col: &Path, opts: &GitOptions) -> Result<RebasePulled, SyncError> {
    apinata_core::squash_unpushed(col, "m", &copies(sb), &CancelFlag::new(), opts)
}

#[cfg(unix)]
#[test]
fn a_squash_cut_short_is_undone() {
    for unpushed in [false, true] {
        let sb = Sandbox::new();
        let (col, _, tip) = big_change(&sb);
        if unpushed {
            there_and_back(&sb, &col);
        }
        let local = rev(&sb, &col, "HEAD");
        let got = squash(&sb, &col, &small_files(&sb, "trap '' XFSZ; "));
        assert!(matches!(got, Err(SyncError::Failed { .. })), "{got:?}");
        untouched(&sb, &col, &local);
        let got = squash(&sb, &col, &sb.options()).unwrap();
        assert_eq!(got, RebasePulled::FastForwarded { to: tip });
    }
}

// Back at my commits, the next call would take the half-written files for a finished move.
#[cfg(unix)]
#[test]
fn a_squash_that_is_not_undone_yet_leaves_the_branch_where_the_move_began() {
    let sb = Sandbox::new();
    let (col, base, tip) = big_change(&sb);
    there_and_back(&sb, &col);
    let lock = col.join(".git/index.lock");
    let git = real();
    let body = format!(
        "#!/bin/sh\ncase \"$*\" in *' --ff-only '*)\n({SMALL}; {git} \"$@\")\ncode=$?\n\
         : > '{}'\nexit $code ;; esac\nexec {git} \"$@\"\n",
        lock.display()
    );
    let bin = sb.fake_git("locks", &body);
    let opts = sb.options().env("PATH", path_with(&bin));
    let got = squash(&sb, &col, &opts);
    assert!(got.is_err(), "{got:?}");
    assert!(marked(&sb, &col));
    assert_eq!(rev(&sb, &col, "HEAD"), base);
    fs::remove_file(lock).unwrap();
    untouched_after_settling(&sb, &col, &base);
    let got = squash(&sb, &col, &sb.options()).unwrap();
    assert_eq!(got, RebasePulled::FastForwarded { to: tip });
}

/// [`untouched`] once the next call has undone the move.
#[cfg(unix)]
fn untouched_after_settling(sb: &Sandbox, col: &Path, local: &str) {
    assert!(commit_all(col, "m", &sb.options()).unwrap().is_none());
    untouched(sb, col, local);
}

// Git before 2.35 removes the folder it was started in, and here the merge fails after that.
#[cfg(unix)]
#[test]
fn a_pull_by_hand_that_fails_after_the_collections_folder_went_is_undone() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[("api/r.yml", Some(OLD)), ("b.txt", Some(OLD))]);
    let local = rev(&sb, &col, "HEAD");
    let edits = [
        ("api/r.yml", None),
        ("apis/r.yml", Some(OLD)),
        ("b.txt", Some(NEW)),
    ];
    let tip = teammate(&sb, &edits);
    let (api, top) = (col.join("api"), col.display());
    let before = snapshot(&col);
    let breaks = format!(
        "rm -r '{top}/api'; mkdir '{top}/apis'; printf 'old te' > '{top}/apis/r.yml'; \
         echo 'error: unable to write file b.txt' >&2; exit 1"
    );
    let (opts, _) = wrapped(&sb, "breaks", "merge", &breaks, "");
    let got = apinata_core::pull(&api, &CancelFlag::new(), &opts);
    assert!(
        matches!(&got, Err(SyncError::Failed { stderr }) if stderr.contains("b.txt")),
        "{got:?}"
    );
    assert!(!marked(&sb, &col));
    assert_eq!(snapshot(&col), before);
    untouched(&sb, &col, &local);
    let done = apinata_core::pull(&api, &CancelFlag::new(), &sb.options()).unwrap();
    assert_eq!(done.to, tip);
}
