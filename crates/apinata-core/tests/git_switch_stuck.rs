//! Switching branch while a file cannot be removed, changed or created here: its folder is closed
//! on Unix, and on Windows another program holds the file or the folder takes no new one.

#[cfg(unix)]
use crate::common::ModeGuard;
use crate::git_support::{SCRUBBED, Sandbox, write};
#[cfg(unix)]
use crate::git_support::{path_with, real_git};
#[cfg(unix)]
use crate::git_sync::wrapped;
use crate::git_sync::{clean, rev};

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use apinata_core::{
    CommitError, GitError, GitOptions, SwitchError, Switched, branches, commit_all, settle_move,
    switch_branch,
};

/// Which branches have the stuck file `ro/x.yml`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stuck {
    /// Only `main`, where the switch starts.
    Old,
    /// Both, with different texts.
    Changed,
    /// Only `feature`, where it goes.
    New,
    /// Both, but `main` calls it `ro/X.yml`. Only for a disk that ignores case.
    Case,
}

fn ignores_case(root: &Path) -> bool {
    root.join(".GIT").exists()
}

/// A repository on `main` beside a branch `feature`, which also changes `a/a.txt` and adds `z.yml`.
fn repo(sb: &Sandbox, stuck: Stuck) -> PathBuf {
    let root = sb.repo("repo");
    write(&root, "a/a.txt", "main\n");
    write(&root, "ro/keep.yml", "keep\n");
    match stuck {
        Stuck::New => {}
        Stuck::Case => write(&root, "ro/X.yml", "old text\n"),
        _ => write(&root, "ro/x.yml", "old text\n"),
    }
    sb.commit_all(&root, "main");
    sb.git(&root, &["switch", "-q", "-c", "feature"]);
    write(&root, "a/a.txt", "feature\n");
    write(&root, "z.yml", "feature\n");
    match stuck {
        Stuck::Old => fs::remove_file(root.join("ro/x.yml")).unwrap(),
        Stuck::Case => {
            sb.git(&root, &["rm", "-q", "ro/X.yml"]);
            write(&root, "ro/x.yml", "new text\n");
        }
        _ => write(&root, "ro/x.yml", "new text\n"),
    }
    sb.commit_all(&root, "feature");
    sb.git(&root, &["switch", "-q", "main"]);
    root
}

#[cfg(unix)]
type Held = crate::common::ModeGuard;

/// Keep git from touching `ro/x.yml` until the result is dropped.
#[cfg(unix)]
fn hold(root: &Path, _: Stuck, _: &mut Vec<String>) -> Held {
    crate::common::ModeGuard::set(root.join("ro"), 0o555)
}

#[cfg(windows)]
struct Held {
    _file: Option<fs::File>,
    folder: Option<PathBuf>,
}

/// Everyone, in every language of Windows.
#[cfg(windows)]
const EVERYONE: &str = "S-1-1-0";

/// Denies everyone the right to make a file in the folder `$env:CLOSED`, and prints the rules.
/// `icacls /deny` can also deny SYNCHRONIZE, which listing the folder needs; .NET leaves it out.
#[cfg(windows)]
const CLOSE: &str = "$ErrorActionPreference = 'Stop'
$folder = [System.IO.DirectoryInfo]::new($env:CLOSED)
$rules = $folder.GetAccessControl('Access')
$who = [System.Security.Principal.SecurityIdentifier]::new($env:WHO)
$rules.AddAccessRule([System.Security.AccessControl.FileSystemAccessRule]::new($who, 'CreateFiles', 'Deny'))
$folder.SetAccessControl($rules)
$folder.GetAccessControl('Access').GetSecurityDescriptorSddlForm('Access')";

/// A program that lets others read and write the file but not delete it, or a folder in which
/// nobody may make a file. Adds what it did to `log`.
#[cfg(windows)]
fn hold(root: &Path, stuck: Stuck, log: &mut Vec<String>) -> Held {
    use std::os::windows::fs::OpenOptionsExt as _;
    if stuck == Stuck::New {
        let folder = root.join("ro");
        // Windows PowerShell, whose .NET has these methods on the folder itself. No cmdlets: a
        // PSModulePath inherited from a newer PowerShell can keep it from loading them.
        let out = Command::new("powershell.exe")
            .args(["-NoProfile", "-NonInteractive", "-Command", CLOSE])
            .env("CLOSED", &folder)
            .env("WHO", EVERYONE)
            .output()
            .unwrap();
        // Made before the check, so that a rule that was set in spite of an error goes too.
        let held = Held {
            _file: None,
            folder: Some(folder.clone()),
        };
        log.push(heard("deny making files in ro", &out));
        let shown = Command::new("icacls").arg(&folder).output().unwrap();
        log.push(heard("icacls ro", &shown));
        assert!(out.status.success(), "the folder could not be closed");
        return held;
    }
    // 3 is FILE_SHARE_READ and FILE_SHARE_WRITE.
    let mut options = fs::OpenOptions::new();
    let file = options.read(true).share_mode(3);
    Held {
        _file: Some(file.open(root.join("ro/x.yml")).unwrap()),
        folder: None,
    }
}

#[cfg(windows)]
impl Drop for Held {
    fn drop(&mut self) {
        if let Some(folder) = &self.folder {
            let _ = Command::new("icacls")
                .arg(folder)
                .args(["/remove:d", &format!("*{EVERYONE}")])
                .output();
        }
    }
}

/// Print `line` also when the test passes: the runner hides what `println!` says then.
fn tell(line: &str) {
    std::io::stderr()
        .write_all(format!("\n{line}\n").as_bytes())
        .unwrap();
}

/// One line with the exit code and the words of a finished program.
fn heard(what: &str, out: &Output) -> String {
    format!(
        "{what}: exit {:?}, stdout {:?}, stderr {:?}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

/// Run git without requiring success, add what it said to `log`, and return its exit code and
/// stdout.
fn measured(
    sb: &Sandbox,
    root: &Path,
    args: &[&str],
    log: &mut Vec<String>,
) -> (Option<i32>, String) {
    let mut cmd = Command::new("git");
    cmd.args(args).current_dir(root).envs(sb.env());
    for name in SCRUBBED {
        cmd.env_remove(name);
    }
    let out = cmd.output().unwrap();
    log.push(heard(&format!("git {}", args.join(" ")), &out));
    let said = String::from_utf8_lossy(&out.stdout).into_owned();
    (out.status.code(), said)
}

/// Every file in `ro` with its text, named as the disk names it.
fn on_disk(root: &Path) -> std::io::Result<String> {
    let mut files = Vec::new();
    for entry in fs::read_dir(root.join("ro"))? {
        let path = entry?.path();
        let text = fs::read_to_string(&path);
        files.push(format!("{:?} {text:?}", path.file_name().unwrap()));
    }
    files.sort();
    Ok(files.join(", "))
}

/// Require that the closed folder takes no new file and can still be listed. Otherwise the
/// row would measure something else.
fn check_closed(root: &Path, log: &mut Vec<String>) {
    let probe = root.join("ro/probe");
    let made = fs::File::create_new(&probe).map(drop);
    let listed = on_disk(root);
    log.push(format!("closed ro: new file {made:?}, listing {listed:?}"));
    if made.is_ok() {
        fs::remove_file(&probe).unwrap();
    }
    assert!(made.is_err(), "the closed folder still takes a new file");
    assert!(listed.is_ok(), "the closed folder cannot be listed");
}

/// Switch with `stuck` in the way, and compare the status after it and what a commit of everything
/// would then hold. Adds each step to `log`; `Err` is a different result, a panic none at all.
fn measure(stuck: Stuck, shown: &str, staged: &str, log: &mut Vec<String>) -> Result<(), String> {
    let sb = Sandbox::new();
    let root = repo(&sb, stuck);
    assert!(
        stuck != Stuck::Case || ignores_case(&root),
        "this disk tells upper from lower case"
    );
    log.push(format!("before, in ro: {:?}", on_disk(&root)));
    let held = hold(&root, stuck, log);
    if stuck == Stuck::New {
        check_closed(&root, log);
    }
    let mut git = |args: &[&str]| measured(&sb, &root, args, log);
    git(&["--version"]);
    let (code, _) = git(&["switch", "-q", "feature"]);
    let (_, head) = git(&["symbolic-ref", "--short", "HEAD"]);
    let (_, status) = git(&["status", "--porcelain"]);
    git(&["ls-files", "--stage"]);
    git(&["diff", "--cached", "--name-status"]);
    git(&["add", "-A"]);
    let (_, index) = git(&["diff", "--cached", "--name-status"]);
    drop(held);
    let got = (code, head.as_str(), status.as_str(), index.as_str());
    let expected = (Some(0), "feature\n", shown, staged);
    log.push(format!("(exit, HEAD, status, staged): {got:?}"));
    log.push(format!("expected: {expected:?}"));
    let files = on_disk(&root);
    log.push(format!("after, in ro: {files:?}"));
    if got != expected {
        return Err(format!("{got:?}"));
    }
    files.expect("ro can be listed after the switch");
    Ok(())
}

/// The words of a caught panic.
fn reason(panic: &(dyn std::any::Any + Send)) -> &str {
    let text = panic.downcast_ref::<String>().map(String::as_str);
    text.or_else(|| panic.downcast_ref::<&str>().copied())
        .unwrap_or("a panic without words")
}

// What the recorded switch rests on: git says that it switched, and the next commit of everything
// would send the old state to the new branch. A row that cannot be measured does not stop the others.
#[test]
fn git_says_it_switched_although_a_file_is_stuck() {
    let rows = [
        (Stuck::Old, "?? ro/x.yml\n", "A\tro/x.yml\n"),
        (Stuck::Changed, " M ro/x.yml\n", "M\tro/x.yml\n"),
        (Stuck::New, " D ro/x.yml\n", "D\tro/x.yml\n"),
        (Stuck::Case, " M ro/x.yml\n", "M\tro/x.yml\n"),
    ];
    let mut wrong = Vec::new();
    for (stuck, shown, staged) in rows {
        let mut log = Vec::new();
        let row = std::panic::AssertUnwindSafe(|| measure(stuck, shown, staged, &mut log));
        let (verdict, fine) = match std::panic::catch_unwind(row) {
            Ok(Ok(())) => ("as expected".to_owned(), true),
            Ok(Err(got)) => (format!("DIFFERENT: {got}"), false),
            Err(panic) => {
                // Only a disk outside Windows may tell upper from lower case.
                let sandbox = Sandbox::new();
                let may =
                    stuck == Stuck::Case && !cfg!(windows) && !ignores_case(&sandbox.repo("plain"));
                (format!("NOT MEASURED: {}", reason(&*panic)), may)
            }
        };
        log.push(verdict.clone());
        let begin = format!("stuck file, {stuck:?}: ");
        tell(&format!("{begin}{}", log.join(&format!("\n{begin}"))));
        if !fine {
            wrong.push(format!("{stuck:?}: {verdict}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

fn to_feature(root: &Path, opts: &GitOptions) -> Result<Switched, SwitchError> {
    let rows = branches(root, opts).unwrap();
    let row = rows.iter().find(|b| b.local.as_deref() == Some("feature"));
    switch_branch(root, row.unwrap(), opts)
}

/// The text of a switch that did not happen.
fn told(got: Result<Switched, SwitchError>) -> String {
    match got {
        Err(SwitchError::Failed { stderr }) => stderr,
        other => panic!("expected Failed, got {other:?}"),
    }
}

/// The refs of moves that are open here or still wait for files.
fn records(sb: &Sandbox, root: &Path) -> String {
    let args = ["for-each-ref", "--format=%(refname)", "refs/worktree"];
    sb.git(root, &args)
}

fn text(root: &Path, rel: &str) -> String {
    fs::read_to_string(root.join(rel)).unwrap()
}

fn branch(sb: &Sandbox, root: &Path) -> String {
    let name = sb.git(root, &["rev-parse", "--abbrev-ref", "HEAD"]);
    name.trim().to_owned()
}

// What was saved is the start of the branch's own text, which looks like git's own half-written file.
#[cfg(unix)]
#[test]
fn a_switch_git_refuses_keeps_a_file_saved_meanwhile() {
    let sb = Sandbox::new();
    let root = repo(&sb, Stuck::Old);
    let (opts, _) = wrapped(&sb, "saves", "switch", "printf fea > z.yml", ":");
    let got = to_feature(&root, &opts);
    assert!(
        matches!(&got, Err(SwitchError::WouldOverwrite { paths }) if *paths == ["z.yml"]),
        "{got:?}"
    );
    assert_eq!(text(&root, "z.yml"), "fea");
    assert_eq!(
        (branch(&sb, &root), records(&sb, &root)),
        ("main".into(), String::new())
    );
}

#[test]
fn a_switch_during_a_merge_is_refused_and_leaves_no_record() {
    let sb = Sandbox::new();
    let root = repo(&sb, Stuck::Old);
    let merge = root.join(".git/MERGE_HEAD");
    fs::write(&merge, format!("{}\n", rev(&sb, &root, "feature"))).unwrap();
    let said = told(to_feature(&root, &sb.options()));
    assert!(said.contains("while merging"), "{said}");
    assert!(merge.exists());
    assert_eq!(
        (branch(&sb, &root), records(&sb, &root)),
        ("main".into(), String::new())
    );
}

#[test]
fn an_old_file_that_stays_is_named_and_not_committed() {
    for detached in [false, true] {
        let sb = Sandbox::new();
        let root = repo(&sb, Stuck::Old);
        if detached {
            sb.git(&root, &["switch", "-q", "--detach"]);
        }
        let held = hold(&root, Stuck::Old, &mut Vec::new());
        let left = to_feature(&root, &sb.options()).unwrap().left.unwrap();
        let start = "ro/x.yml is not in the version you have checked out, but the old file could \
                     not be removed here: ";
        assert!(left.starts_with(start), "{left}");
        assert_eq!(branch(&sb, &root), "feature");
        assert_eq!(text(&root, "a/a.txt"), "feature\n");
        write(&root, "own.yml", "mine\n");
        let got = commit_all(&root, "m", &sb.options());
        assert!(
            matches!(&got, Err(CommitError::Git(GitError::NotRemoved { path, .. })) if path == "ro/x.yml"),
            "{got:?}"
        );
        drop(held);
        commit_all(&root, "m", &sb.options()).unwrap().unwrap();
        let names = sb.git(&root, &["show", "--name-only", "--format=", "HEAD"]);
        assert_eq!(names, "own.yml\n");
        assert!(!root.join("ro/x.yml").exists() && clean(&sb, &root));
        assert_eq!(records(&sb, &root), "");
    }
}

#[test]
fn a_switch_that_leaves_nothing_behind_says_nothing() {
    let sb = Sandbox::new();
    let root = repo(&sb, Stuck::Old);
    assert_eq!(to_feature(&root, &sb.options()).unwrap().left, None);
    assert!(!root.join("ro/x.yml").exists() && clean(&sb, &root));
    assert_eq!(records(&sb, &root), "");
}

#[test]
fn a_switch_waits_for_a_move_that_runs() {
    let sb = Sandbox::new();
    let root = repo(&sb, Stuck::Old);
    let lock = fs::File::create(root.join(".git/apinata-move.lock")).unwrap();
    lock.try_lock().unwrap();
    let said = told(to_feature(&root, &sb.options()));
    assert!(
        said.contains("is finishing a pull or a branch switch here"),
        "{said}"
    );
    assert_eq!(branch(&sb, &root), "main");
    assert!(clean(&sb, &root));
    lock.unlock().unwrap();
    to_feature(&root, &sb.options()).unwrap();
}

// The files and the index are at the new branch when git stops, and its lock keeps the next step out.
#[cfg(unix)]
#[test]
fn a_switch_killed_halfway_is_put_back_by_the_next_call() {
    let sb = Sandbox::new();
    let root = repo(&sb, Stuck::Changed);
    let half = format!(
        "'{}' read-tree -m -u feature; printf fea > a/a.txt; : > .git/index.lock; \
         echo 'fatal: stopped' >&2; exit 1",
        real_git().display()
    );
    let (opts, _) = wrapped(&sb, "half", "switch", &half, ":");
    let said = told(to_feature(&root, &opts));
    assert!(said.contains("stopped"), "{said}");
    assert_eq!(records(&sb, &root), "refs/worktree/apinata-move\n");
    assert_eq!(text(&root, "a/a.txt"), "fea");
    fs::remove_file(root.join(".git/index.lock")).unwrap();
    assert!(commit_all(&root, "m", &sb.options()).unwrap().is_none());
    assert_eq!(branch(&sb, &root), "main");
    assert_eq!(text(&root, "a/a.txt"), "main\n");
    assert_eq!(text(&root, "ro/x.yml"), "old text\n");
    assert!(!root.join("z.yml").exists() && clean(&sb, &root));
    assert_eq!(records(&sb, &root), "");
}

#[cfg(unix)]
#[test]
fn a_commit_made_while_the_switch_is_recorded_stops_it() {
    let sb = Sandbox::new();
    let root = repo(&sb, Stuck::Old);
    let late = format!("'{}' commit -q --allow-empty -m late", real_git().display());
    let (opts, _) = wrapped(&sb, "late", "commit-tree", &late, ":");
    let said = told(to_feature(&root, &opts));
    assert!(
        said.starts_with("Another program switched or committed meanwhile."),
        "{said}"
    );
    assert_eq!(sb.git(&root, &["log", "-1", "--format=%s"]), "late\n");
    assert_eq!(
        (branch(&sb, &root), records(&sb, &root)),
        ("main".into(), String::new())
    );
    assert!(clean(&sb, &root));
}

/// A commit on top of `feature` without `ro/x.yml`, which `feature` itself has.
#[cfg(unix)]
fn newer(sb: &Sandbox, root: &Path) -> String {
    let checked = rev(sb, root, "feature");
    sb.git(root, &["switch", "-q", "feature"]);
    fs::remove_file(root.join("ro/x.yml")).unwrap();
    sb.commit_all(root, "newer");
    let newer = rev(sb, root, "HEAD");
    sb.git(root, &["switch", "-q", "main"]);
    sb.git(root, &["update-ref", "refs/heads/feature", &checked]);
    newer
}

#[cfg(unix)]
#[test]
fn a_branch_that_moves_during_the_check_stops_the_switch() {
    let moved = "Another program changed or deleted the branch feature meanwhile. No file was \
                 changed. Try again.";
    for deleted in [false, true] {
        let sb = Sandbox::new();
        let root = repo(&sb, Stuck::Changed);
        let newer = newer(&sb, &root);
        let change = match deleted {
            true => "-d refs/heads/feature".to_owned(),
            false => format!("refs/heads/feature {newer}"),
        };
        let change = format!("'{}' update-ref {change}", real_git().display());
        let (opts, _) = wrapped(&sb, "moves", "checkout-index", &change, ":");
        assert_eq!(told(to_feature(&root, &opts)), moved);
        assert_eq!(
            (branch(&sb, &root), records(&sb, &root)),
            ("main".into(), String::new())
        );
        assert_eq!(text(&root, "ro/x.yml"), "old text\n");
        assert!(clean(&sb, &root));
    }
}

// Both branches start at one commit, so nothing is recorded, and no file may move either.
#[cfg(unix)]
#[test]
fn a_branch_that_moves_away_from_heads_commit_stops_the_switch() {
    let sb = Sandbox::new();
    let root = repo(&sb, Stuck::Old);
    let newer = rev(&sb, &root, "feature");
    sb.git(&root, &["branch", "-q", "-f", "feature", "main"]);
    // It moves right after the look at its commit.
    let body = format!(
        "#!/bin/sh\n'{real}' \"$@\"\ncode=$?\ncase \"$*\" in *\"refs/heads/feature^{{commit}}\") \
         '{real}' update-ref refs/heads/feature {newer} ;; esac\nexit $code\n",
        real = real_git().display()
    );
    let bin = sb.fake_git("moves", &body);
    let opts = sb.options().env("PATH", path_with(&bin));
    let said = told(to_feature(&root, &opts));
    assert!(said.contains("the branch feature meanwhile"), "{said}");
    assert_eq!(branch(&sb, &root), "main");
    assert_eq!(text(&root, "a/a.txt"), "main\n");
    assert!(clean(&sb, &root));
}

// The branch moves after the last look, so git takes the files to a commit nobody checked.
#[cfg(unix)]
#[test]
fn an_old_file_is_named_also_when_the_branch_moved_as_git_switched() {
    let sb = Sandbox::new();
    let root = repo(&sb, Stuck::Changed);
    let newer = newer(&sb, &root);
    let change = format!(
        "'{}' update-ref refs/heads/feature {newer}",
        real_git().display()
    );
    let (opts, _) = wrapped(&sb, "moves", "switch", &change, ":");
    let held = hold(&root, Stuck::Changed, &mut Vec::new());
    let left = to_feature(&root, &opts).unwrap().left;
    assert_eq!(rev(&sb, &root, "HEAD"), newer);
    assert!(
        left.as_deref()
            .is_some_and(|left| left.starts_with("ro/x.yml ")),
        "{left:?}"
    );
    write(&root, "own.yml", "mine\n");
    let got = commit_all(&root, "m", &sb.options());
    assert!(
        matches!(&got, Err(CommitError::Git(GitError::NotRemoved { path, .. })) if path == "ro/x.yml"),
        "{got:?}"
    );
    drop(held);
    commit_all(&root, "m", &sb.options()).unwrap().unwrap();
    let names = sb.git(&root, &["show", "--name-only", "--format=", "HEAD"]);
    assert_eq!(names, "own.yml\n");
    assert!(!root.join("ro/x.yml").exists());
    assert_eq!(records(&sb, &root), "");
}

// The hook's commit is on top of the branch, so HEAD is not where the switch went either.
#[cfg(unix)]
#[test]
fn a_file_that_a_hook_takes_out_of_git_stays() {
    use std::os::unix::fs::PermissionsExt as _;
    let sb = Sandbox::new();
    let root = repo(&sb, Stuck::Old);
    let hook = root.join(".git/hooks/post-checkout");
    write(
        &root,
        ".git/hooks/post-checkout",
        "#!/bin/sh\ngit rm -q --cached ro/keep.yml && git commit -q -m hook\n",
    );
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(to_feature(&root, &sb.options()).unwrap().left, None);
    assert_eq!(sb.git(&root, &["log", "-1", "--format=%s"]), "hook\n");
    assert_eq!(text(&root, "ro/keep.yml"), "keep\n");
    assert_eq!(records(&sb, &root), "");
}

/// A `post-checkout` hook that takes `file` out of git once HEAD is on `feature`, commits that, and
/// then runs `more`.
#[cfg(unix)]
fn untracks(sb: &Sandbox, file: &str, more: &str) {
    let hook = format!(
        "#!/bin/sh\n[ \"$(git symbolic-ref HEAD)\" = refs/heads/feature ] || exit 0\n\
         git rm -q --cached {file} && git commit -q -m hook\n{more}\n"
    );
    sb.fake_tool("repo/.git/hooks", "post-checkout", &hook);
}

// The newest switch in the reflog is the hook's, and its commit lacks the file too.
#[cfg(unix)]
#[test]
fn a_file_taken_out_of_git_before_another_switch_stays() {
    let sb = Sandbox::new();
    let root = repo(&sb, Stuck::Old);
    untracks(&sb, "ro/keep.yml", "git switch -q -c other");
    assert_eq!(to_feature(&root, &sb.options()).unwrap().left, None);
    assert_eq!(branch(&sb, &root), "other");
    assert_eq!(text(&root, "ro/keep.yml"), "keep\n");
    assert!(!root.join("ro/x.yml").exists());
    assert_eq!(records(&sb, &root), "");
}

// `rebase --exec` and other callers set it, and git then writes it in place of its own words.
#[cfg(unix)]
#[test]
fn a_reflog_word_from_outside_does_not_hide_an_old_file() {
    let sb = Sandbox::new();
    let root = repo(&sb, Stuck::Old);
    let opts = sb.options().env("GIT_REFLOG_ACTION", "rebase");
    let held = hold(&root, Stuck::Old, &mut Vec::new());
    let left = to_feature(&root, &opts).unwrap().left;
    drop(held);
    assert!(
        left.as_deref()
            .is_some_and(|left| left.starts_with("ro/x.yml ")),
        "{left:?}"
    );
    let words = sb.git(&root, &["log", "-g", "-1", "--format=%gs", "HEAD", "--"]);
    assert_eq!(words, "checkout: moving from main to feature\n");
}

// The branch moved to a commit that has the file, and a hook then took it out of git. Without a
// reflog nothing tells this from an old file, so it is named and stays.
#[cfg(unix)]
#[test]
fn without_a_reflog_a_file_that_may_be_somebodys_stays_and_is_named() {
    for (more, ends_on) in [(":", "feature"), ("git switch -q -c other", "other")] {
        let sb = Sandbox::new();
        let root = repo(&sb, Stuck::Old);
        let checked = rev(&sb, &root, "feature");
        sb.git(&root, &["switch", "-q", "feature"]);
        write(&root, "ro/x.yml", "old text\n");
        sb.commit_all(&root, "newer");
        let newer = rev(&sb, &root, "HEAD");
        sb.git(&root, &["switch", "-q", "main"]);
        sb.git(&root, &["update-ref", "refs/heads/feature", &checked]);
        fs::remove_file(root.join(".git/logs/HEAD")).unwrap();
        sb.git(&root, &["config", "core.logAllRefUpdates", "false"]);
        untracks(&sb, "ro/x.yml", more);
        let change = format!(
            "'{}' update-ref refs/heads/feature {newer}",
            real_git().display()
        );
        let (opts, _) = wrapped(&sb, "moves", "switch", &change, ":");
        let left = to_feature(&root, &opts).unwrap().left;
        assert_eq!(branch(&sb, &root), ends_on);
        assert_eq!(text(&root, "ro/x.yml"), "old text\n");
        assert_eq!(left.as_deref(), Some(UNSURE));
        assert_eq!(records(&sb, &root), "");
    }
}

#[cfg(unix)]
const UNSURE: &str = "The switch to feature is done. Not in the version you have checked out, but \
                      still here: ro/x.yml. Apinata can't tell whether that is old or kept on \
                      purpose. Look before you commit, and delete what is old.";

// HEAD ends at the commit that was checked, but the switch did not start where it was checked.
#[cfg(unix)]
#[test]
fn a_file_taken_out_of_git_right_before_the_switch_stays_and_is_named() {
    let sb = Sandbox::new();
    let root = repo(&sb, Stuck::Old);
    let real = real_git();
    let real = real.display();
    let change = format!("'{real}' rm -q --cached ro/x.yml; '{real}' commit -q -m taken");
    let (opts, _) = wrapped(&sb, "takes", "switch", &change, ":");
    let checked = rev(&sb, &root, "feature");
    let left = to_feature(&root, &opts).unwrap().left;
    assert_eq!(rev(&sb, &root, "HEAD"), checked);
    assert_eq!(text(&root, "ro/x.yml"), "old text\n");
    assert_eq!(left.as_deref(), Some(UNSURE));
    assert_eq!(records(&sb, &root), "");
}

// The new branch stays, since the other program is on it, so not everything is as it was.
#[cfg(unix)]
#[test]
fn a_switch_that_another_program_made_first_is_told_as_it_is() {
    let sb = Sandbox::new();
    let root = repo(&sb, Stuck::Old);
    sb.git(&root, &["remote", "add", "origin", "../none.git"]);
    let tip = rev(&sb, &root, "feature");
    sb.git(&root, &["update-ref", "refs/remotes/origin/fresh", &tip]);
    let change = format!("'{}' switch -q fresh", real_git().display());
    let (opts, _) = wrapped(&sb, "first", "commit-tree", &change, ":");
    let rows = branches(&root, &sb.options()).unwrap();
    let row = rows.iter().find(|b| b.local.is_none()).unwrap();
    assert_eq!(
        told(switch_branch(&root, row, &opts)),
        "Another program switched or committed meanwhile. This switch changed no file. Try again."
    );
    let upstream = ["rev-parse", "--abbrev-ref", "fresh@{upstream}"];
    assert_eq!(sb.git(&root, &upstream), "origin/fresh\n");
    assert_eq!(
        (branch(&sb, &root), records(&sb, &root)),
        ("fresh".into(), String::new())
    );
}

/// `repo` with a collection in `col` that only `main` has.
#[cfg(unix)]
fn with_collection(sb: &Sandbox) -> PathBuf {
    let root = repo(sb, Stuck::Old);
    write(&root, "col/r.yml", "request\n");
    sb.commit_all(&root, "collection");
    root
}

// A git before 2.35 also takes away the folder it runs in, which the fake one does here.
#[cfg(unix)]
#[test]
fn a_switch_to_a_branch_without_the_collection_names_an_old_file() {
    let sb = Sandbox::new();
    let root = with_collection(&sb);
    let (opts, _) = wrapped(&sb, "gone", "switch", ":", "rmdir \"$PWD\"");
    let held = hold(&root, Stuck::Old, &mut Vec::new());
    let left = to_feature(&root.join("col"), &opts).unwrap().left;
    assert!(
        left.as_deref()
            .is_some_and(|left| left.starts_with("ro/x.yml ")),
        "{left:?}"
    );
    assert!(!root.join("col").exists());
    assert_eq!(branch(&sb, &root), "feature");
    assert_eq!(records(&sb, &root), "refs/worktree/apinata-left\n");
    drop(held);
    assert!(commit_all(&root, "m", &sb.options()).unwrap().is_none());
    assert!(clean(&sb, &root));
    assert_eq!(records(&sb, &root), "");
}

#[cfg(unix)]
#[test]
fn a_switch_that_stops_after_the_collection_went_is_put_back_at_once() {
    let sb = Sandbox::new();
    let root = with_collection(&sb);
    let half = format!(
        "'{}' read-tree -m -u feature; rmdir \"$PWD\"; echo 'fatal: stopped' >&2; exit 1",
        real_git().display()
    );
    let (opts, _) = wrapped(&sb, "half", "switch", &half, ":");
    let said = told(to_feature(&root.join("col"), &opts));
    assert!(said.contains("stopped"), "{said}");
    assert_eq!(branch(&sb, &root), "main");
    assert_eq!(text(&root, "col/r.yml"), "request\n");
    assert_eq!(text(&root, "ro/x.yml"), "old text\n");
    assert!(clean(&sb, &root));
    assert_eq!(records(&sb, &root), "");
}

/// What a switch to `feature` says it could not do yet.
fn left(root: &Path, opts: &GitOptions) -> String {
    to_feature(root, opts).unwrap().left.unwrap()
}

#[test]
fn a_switch_names_a_file_that_git_did_not_write() {
    for stuck in [Stuck::Changed, Stuck::New] {
        let sb = Sandbox::new();
        let root = repo(&sb, stuck);
        let held = hold(&root, stuck, &mut Vec::new());
        let said = left(&root, &sb.options());
        drop(held);
        assert!(
            said.starts_with("The switch to feature is done, but "),
            "{stuck:?}: {said}"
        );
        assert!(said.contains("ro/x.yml"), "{stuck:?}: {said}");
        assert_eq!(branch(&sb, &root), "feature");
    }
}

#[cfg(unix)]
#[test]
fn a_hooks_edit_is_not_taken_for_an_unwritten_file() {
    for code in [0, 1] {
        let sb = Sandbox::new();
        let root = repo(&sb, Stuck::New);
        let hook = format!("#!/bin/sh\necho hook >> a/a.txt\nexit {code}\n");
        sb.fake_tool("repo/.git/hooks", "post-checkout", &hook);
        assert_eq!(to_feature(&root, &sb.options()).unwrap().left, None);
        assert_eq!(branch(&sb, &root), "feature");
        assert_eq!(text(&root, "a/a.txt"), "feature\nhook\n");
        assert_eq!(text(&root, "ro/x.yml"), "new text\n");
        assert_eq!(records(&sb, &root), "");
    }
}

/// Options whose git fails at `on` once HEAD is on `feature`.
#[cfg(unix)]
fn fails_after(sb: &Sandbox, on: &str) -> GitOptions {
    let fails = format!(
        "if [ \"$('{}' symbolic-ref -q HEAD)\" = refs/heads/feature ]; then \
         echo broken >&2; exit 1; fi",
        real_git().display()
    );
    wrapped(sb, "fails", on, &fails, ":").0
}

#[cfg(unix)]
const UNWRITTEN: &str = "The switch to feature is done, but git could not write ro/x.yml here. \
                         Don't commit yet, or its old state goes into the version you have checked \
                         out. Close programs that use the file, and check that its folder is \
                         writable and that the disk has space. Then run git restore on it.";

// The file goes along to the hook's branch, so it is that one that a commit would change.
#[cfg(unix)]
#[test]
fn an_unwritten_file_is_named_also_when_a_hook_switches_again() {
    let sb = Sandbox::new();
    let root = repo(&sb, Stuck::New);
    let hook = "#!/bin/sh\n[ \"$(git symbolic-ref HEAD)\" = refs/heads/feature ] || exit 0\n\
                git switch -q -c other\n";
    sb.fake_tool("repo/.git/hooks", "post-checkout", hook);
    let held = hold(&root, Stuck::New, &mut Vec::new());
    let said = left(&root, &sb.options());
    drop(held);
    assert_eq!(branch(&sb, &root), "other");
    assert!(said.starts_with(&format!("{WAITS}ro/x.yml. ")), "{said}");
    assert_eq!(records(&sb, &root), MOVING);
    assert!(commit_all(&root, "m", &sb.options()).unwrap().is_none());
    assert_eq!(text(&root, "ro/x.yml"), "new text\n");
    assert_eq!(records(&sb, &root), "");
}

/// A filter `f` for `file` in `root`, as a script in the folder that git's own switch runs it from.
#[cfg(unix)]
pub fn own_filter(sb: &Sandbox, root: &Path, file: &str) {
    let folder = root.strip_prefix(sb.path()).unwrap().join("tools");
    sb.fake_tool(
        folder.to_str().unwrap(),
        "smudge.sh",
        "#!/bin/sh\nsed 's/^/SM:/'\n",
    );
    write(root, ".git/info/exclude", "/tools/\n");
    write(root, ".git/info/attributes", &format!("{file} filter=f\n"));
    sb.git(root, &["config", "filter.f.smudge", "./tools/smudge.sh"]);
    sb.git(root, &["config", "filter.f.clean", "sed 's/^SM://'"]);
    sb.git(root, &["config", "filter.f.required", "true"]);
}

#[cfg(unix)]
#[test]
fn a_required_filter_in_the_repository_does_not_stop_a_switch() {
    let sb = Sandbox::new();
    let root = repo(&sb, Stuck::New);
    own_filter(&sb, &root, "ro/x.yml");
    assert_eq!(to_feature(&root, &sb.options()).unwrap().left, None);
    assert_eq!(text(&root, "ro/x.yml"), "SM:new text\n");
    assert!(clean(&sb, &root));
}

// Git writes the script before the file that needs it.
#[cfg(unix)]
#[test]
fn a_required_filter_that_comes_with_the_branch_does_not_stop_a_switch() {
    let sb = Sandbox::new();
    let root = repo(&sb, Stuck::New);
    sb.git(&root, &["switch", "-q", "feature"]);
    sb.fake_tool("repo/ro", "smudge.sh", "#!/bin/sh\nsed 's/^/SM:/'\n");
    write(&root, ".gitattributes", "z.yml filter=f\n");
    sb.commit_all(&root, "filter");
    sb.git(&root, &["switch", "-q", "main"]);
    sb.git(&root, &["config", "filter.f.smudge", "./ro/smudge.sh"]);
    sb.git(&root, &["config", "filter.f.clean", "sed 's/^SM://'"]);
    sb.git(&root, &["config", "filter.f.required", "true"]);
    assert_eq!(to_feature(&root, &sb.options()).unwrap().left, None);
    assert_eq!(text(&root, "z.yml"), "SM:feature\n");
    assert!(clean(&sb, &root));
}

// Git can't make a second record here, so nothing would hold a commit up.
#[cfg(unix)]
#[test]
fn without_a_record_the_text_says_not_to_commit() {
    let sb = Sandbox::new();
    let root = repo(&sb, Stuck::New);
    let opts = fails_after(&sb, "commit-tree");
    let held = hold(&root, Stuck::New, &mut Vec::new());
    let said = left(&root, &opts);
    drop(held);
    assert_eq!(said, UNWRITTEN);
    assert!(!said.contains(" wait"), "{said}");
}

// Committed with Windows line ends before the rule came, so git calls it changed from the start.
#[test]
fn a_file_git_always_calls_changed_does_not_stop_a_switch() {
    let sb = Sandbox::new();
    let root = repo(&sb, Stuck::New);
    sb.git(&root, &["switch", "-q", "feature"]);
    write(&root, "e.txt", "one\r\ntwo\n");
    sb.commit_all(&root, "line ends");
    // With `text` alone git writes the line ends of the system.
    write(&root, ".gitattributes", "e.txt text eol=lf\n");
    sb.git(&root, &["add", ".gitattributes"]);
    sb.git(&root, &["commit", "-q", "-m", "rule"]);
    sb.git(&root, &["switch", "-q", "-f", "main"]);
    assert!(clean(&sb, &root));
    to_feature(&root, &sb.options()).unwrap();
    assert_eq!(branch(&sb, &root), "feature");
    assert_eq!(text(&root, "e.txt"), "one\r\ntwo\n");
    assert_eq!(records(&sb, &root), "");
}

// Both can happen at once, and each needs its own words.
#[cfg(unix)]
#[test]
fn a_switch_names_the_unwritten_and_the_old_file() {
    let sb = Sandbox::new();
    let root = repo(&sb, Stuck::Old);
    sb.git(&root, &["switch", "-q", "feature"]);
    write(&root, "ro/n.yml", "new text\n");
    sb.commit_all(&root, "new");
    sb.git(&root, &["switch", "-q", "main"]);
    let held = hold(&root, Stuck::Old, &mut Vec::new());
    let said = left(&root, &sb.options());
    drop(held);
    assert!(said.starts_with(&format!("{WAITS}ro/n.yml. ")), "{said}");
    assert!(
        said.contains(" ro/x.yml is not in the version you have checked out"),
        "{said}"
    );
}

const WAITS: &str = "The switch to feature is done, but not every file could be written here yet: ";
const MOVING: &str = "refs/worktree/apinata-move\n";
#[cfg(unix)]
const LEFT: &str = "refs/worktree/apinata-left\n";

/// Why no commit is made now.
fn held_up(sb: &Sandbox, root: &Path) -> String {
    commit_all(root, "m", &sb.options())
        .unwrap_err()
        .to_string()
}

/// The next call finishes the switch, and nothing is left to commit.
fn finishes(sb: &Sandbox, root: &Path) {
    assert!(commit_all(root, "m", &sb.options()).unwrap().is_none());
    assert_eq!(branch(sb, root), "feature");
    assert!(clean(sb, root));
    assert_eq!(records(sb, root), "");
}

#[test]
fn a_switch_that_could_not_write_a_file_holds_commits_and_finishes() {
    for (stuck, detached) in [
        (Stuck::Changed, false),
        (Stuck::New, false),
        (Stuck::New, true),
        (Stuck::Case, false),
    ] {
        let sb = Sandbox::new();
        let root = repo(&sb, stuck);
        if stuck == Stuck::Case && !ignores_case(&root) {
            continue;
        }
        if detached {
            sb.git(&root, &["switch", "-q", "--detach"]);
        }
        let held = hold(&root, stuck, &mut Vec::new());
        let want = format!(
            "{WAITS}ro/x.yml. Commits, pulls and switches wait until that is done. Nothing is \
             lost. Make the folder writable or close the program that uses the file, then try \
             again."
        );
        assert_eq!(left(&root, &sb.options()), want);
        for _ in 0..2 {
            let why = held_up(&sb, &root);
            assert!(
                why.contains("ro/x.yml could not be written or removed: "),
                "{why}"
            );
            assert_eq!(records(&sb, &root), MOVING);
        }
        drop(held);
        finishes(&sb, &root);
        assert_eq!(text(&root, "ro/x.yml"), "new text\n");
    }
}

// Each is what a cut-off pull would take for git's own half-written file.
#[cfg(unix)]
#[test]
fn an_old_file_somebody_took_over_stays_while_a_new_one_waits() {
    let sb = Sandbox::new();
    let root = repo(&sb, Stuck::New);
    let names = ["cut", "empty", "ignored", "staged"].map(|name| format!("ro/{name}.yml"));
    for name in &names {
        write(&root, name, "old text\n");
    }
    sb.commit_all(&root, "only on main");
    let held = hold(&root, Stuck::New, &mut Vec::new());
    let said = left(&root, &sb.options());
    assert!(said.starts_with(&format!("{WAITS}ro/x.yml. ")), "{said}");
    assert_eq!(records(&sb, &root), format!("{LEFT}{MOVING}"));
    write(&root, "ro/cut.yml", "old");
    write(&root, "ro/empty.yml", "");
    write(&root, ".git/info/exclude", "ro/ignored.yml\n");
    sb.git(&root, &["add", "ro/staged.yml"]);
    held_up(&sb, &root);
    drop(held);
    settle_move(&root, &sb.options()).unwrap();
    let texts = names.map(|name| text(&root, &name));
    assert_eq!(texts, ["old", "", "old text\n", "old text\n"]);
    let staged = sb.git(&root, &["diff", "--cached", "--name-status"]);
    assert_eq!(staged, "A\tro/staged.yml\n");
    assert_eq!(text(&root, "ro/x.yml"), "new text\n");
    assert_eq!(records(&sb, &root), "");
}

#[cfg(unix)]
#[test]
fn what_git_could_not_tell_is_not_claimed() {
    let sb = Sandbox::new();
    let root = repo(&sb, Stuck::New);
    let opts = fails_after(&sb, "--untracked-files=no");
    let held = hold(&root, Stuck::New, &mut Vec::new());
    assert_eq!(
        left(&root, &opts),
        "The switch to feature is done, but git could not say whether every file was written here. \
         Commits, pulls and switches wait until Apinata has checked. Nothing is lost. Try again."
    );
    held_up(&sb, &root);
    drop(held);
    finishes(&sb, &root);
    assert_eq!(text(&root, "ro/x.yml"), "new text\n");
}

/// A repository whose `main` has `old`, a file its own rules ignore, and whose `feature` has
/// neither that file nor the rules: `rules` gives the file with them on both branches.
#[cfg(unix)]
fn with_rules(sb: &Sandbox, old: &str, rules: (&str, &str, &str)) -> PathBuf {
    let (file, before, after) = rules;
    let root = repo(sb, Stuck::Old);
    write(&root, old, "log\n");
    write(&root, "ro/z.log", "log\n");
    if !before.is_empty() {
        write(&root, file, before);
    }
    sb.git(&root, &["add", "-A", "-f"]);
    sb.git(&root, &["commit", "-q", "-m", "rules"]);
    sb.git(&root, &["switch", "-q", "feature"]);
    write(&root, file, after);
    sb.commit_all(&root, "no rules");
    sb.git(&root, &["switch", "-q", "main"]);
    root
}

/// The next call that finds the folders open does everything at once.
#[cfg(unix)]
#[test]
fn an_old_file_that_only_old_rules_hide_is_not_committed_later() {
    let exclude = ".git/info/exclude";
    for (old, rules, own) in [
        ("ro/a.log", ("ro/.gitignore", "*.log\n", "# none\n"), ""),
        ("ro/sub/a.log", ("ro/.gitignore", "*.log\n", "# none\n"), ""),
        ("ro/a.log", ("ro/.gitignore", "", "!*.log\n"), "*.log\n"),
    ] {
        let sb = Sandbox::new();
        let root = with_rules(&sb, old, rules);
        write(&root, exclude, own);
        sb.git(&root, &["rm", "-q", "ro/x.yml"]);
        sb.git(&root, &["commit", "-q", "-m", "without x"]);
        let folder = root.join(old).parent().unwrap().to_path_buf();
        let inner = crate::common::ModeGuard::set(&folder, 0o555);
        let held = hold(&root, Stuck::Old, &mut Vec::new());
        let said = left(&root, &sb.options());
        assert!(
            said.starts_with(&format!("{WAITS}ro/.gitignore. ")),
            "{old}: {said}"
        );
        let named = " is not in the version you have checked out, but the old file could not be \
                     removed here: git ignores it, maybe only until the switch is finished";
        assert!(said.contains(named), "{old}: {said}");
        assert!(said.contains(old), "{old}: {said}");
        for _ in 0..2 {
            held_up(&sb, &root);
            assert_eq!(records(&sb, &root), format!("{LEFT}{MOVING}"));
        }
        // The one is no longer the old file, and the other never was.
        drop((held, inner));
        write(&root, "ro/z.log", "log\nmine\n");
        write(&root, "ro/new.log", "log\n");
        settle_move(&root, &sb.options()).unwrap();
        assert_eq!(records(&sb, &root), "");
        assert!(!root.join(old).exists(), "{old}");
        assert_eq!(text(&root, "ro/z.log"), "log\nmine\n");
        assert_eq!(text(&root, "ro/new.log"), "log\n");
        fs::remove_file(root.join("ro/z.log")).unwrap();
        fs::remove_file(root.join("ro/new.log")).unwrap();
        finishes(&sb, &root);
    }
}

// The rules of these files come from the user, so the switch can't bring them into a commit.
#[cfg(unix)]
#[test]
fn an_old_file_that_the_users_rules_hide_is_let_be() {
    let sb = Sandbox::new();
    let root = with_rules(&sb, "ro/a.log", ("z.txt", "", "z\n"));
    write(&root, ".git/info/exclude", "*.log\n");
    sb.git(&root, &["switch", "-q", "feature"]);
    write(&root, "ro/n.yml", "new text\n");
    sb.commit_all(&root, "new");
    sb.git(&root, &["switch", "-q", "main"]);
    let held = hold(&root, Stuck::Old, &mut Vec::new());
    let said = left(&root, &sb.options());
    assert!(said.contains("ro/x.yml is not in the version"), "{said}");
    assert!(!said.contains(".log"), "{said}");
    drop(held);
    finishes(&sb, &root);
    assert_eq!(text(&root, "ro/a.log"), "log\n");
    assert_eq!(text(&root, "ro/n.yml"), "new text\n");
}

// Nobody knows where the switch went, but a commit goes on top of HEAD all the same.
#[cfg(unix)]
#[test]
fn an_unwritten_file_waits_also_when_nobody_knows_where_the_switch_went() {
    let sb = Sandbox::new();
    let root = repo(&sb, Stuck::Old);
    sb.git(&root, &["switch", "-q", "feature"]);
    write(&root, "ro/n.yml", "new text\n");
    sb.commit_all(&root, "new");
    sb.git(&root, &["switch", "-q", "main"]);
    let real = real_git();
    let real = real.display();
    let change = format!("'{real}' rm -q --cached ro/x.yml; '{real}' commit -q -m taken");
    let (opts, _) = wrapped(&sb, "takes", "switch", &change, ":");
    let held = hold(&root, Stuck::Old, &mut Vec::new());
    let said = left(&root, &opts);
    assert!(said.starts_with(&format!("{WAITS}ro/n.yml. ")), "{said}");
    assert!(said.ends_with(UNSURE), "{said}");
    held_up(&sb, &root);
    assert_eq!(records(&sb, &root), MOVING);
    drop(held);
    settle_move(&root, &sb.options()).unwrap();
    assert_eq!(text(&root, "ro/n.yml"), "new text\n");
    assert_eq!(text(&root, "ro/x.yml"), "old text\n");
    assert_eq!(records(&sb, &root), "");
}

#[cfg(unix)]
#[test]
fn what_waits_for_a_switch_says_that_it_is_done_and_what_to_do() {
    let sb = Sandbox::new();
    let root = repo(&sb, Stuck::New);
    let held = hold(&root, Stuck::New, &mut Vec::new());
    left(&root, &sb.options());
    let begin = "The last branch switch is done, but not every file could be written here yet: \
                 ro/x.yml. What stopped it: ";
    let stuck = format!(
        "{begin}ro/x.yml could not be written or removed: Permission denied (os error 13). \
         Nothing is lost. Make the folder writable or close the program that uses the file, then \
         try again. Apinata then finishes the switch."
    );
    assert_eq!(held_up(&sb, &root), stuck);
    let rows = branches(&root, &sb.options()).unwrap();
    let main = rows.iter().find(|b| b.local.as_deref() == Some("main"));
    let other = switch_branch(&root, main.unwrap(), &sb.options()).unwrap_err();
    assert!(other.to_string().contains(&stuck), "{other}");
    drop(held);
    write(&root, ".git/index.lock", "");
    let locked = held_up(&sb, &root);
    fs::remove_file(root.join(".git/index.lock")).unwrap();
    assert!(!locked.contains("interrupted"), "{locked}");
    assert!(locked.contains("What stopped it: git's lock "), "{locked}");
    finishes(&sb, &root);
}

// One folder is open again by the time the switch is over.
#[cfg(unix)]
#[test]
fn a_file_written_right_after_the_switch_is_not_named() {
    let sb = Sandbox::new();
    let root = repo(&sb, Stuck::New);
    write(&root, "b/keep.yml", "keep\n");
    sb.commit_all(&root, "b");
    sb.git(&root, &["switch", "-q", "feature"]);
    write(&root, "b/keep.yml", "keep\n");
    write(&root, "b/y.yml", "new text\n");
    sb.commit_all(&root, "b too");
    sb.git(&root, &["switch", "-q", "main"]);
    let (opts, _) = wrapped(&sb, "closes", "switch", "chmod 555 b", "chmod 755 b");
    let held = hold(&root, Stuck::New, &mut Vec::new());
    let said = left(&root, &opts);
    assert_eq!(text(&root, "b/y.yml"), "new text\n");
    assert!(said.starts_with(&format!("{WAITS}ro/x.yml. ")), "{said}");
    drop(held);
    finishes(&sb, &root);
}

// Git can neither check the files nor make a second record.
#[cfg(unix)]
#[test]
fn without_a_record_unchecked_files_are_a_reason_not_to_commit() {
    let sb = Sandbox::new();
    let root = repo(&sb, Stuck::New);
    let opts = fails_after(&sb, "--untracked-files=no \"*|*\" commit-tree");
    let held = hold(&root, Stuck::New, &mut Vec::new());
    let said = left(&root, &opts);
    drop(held);
    assert_eq!(
        said,
        "The switch to feature is done, but git could not say whether it wrote every file here. \
         Don't commit yet. Compare the changed files with the last commit first."
    );
}

// The folder can be written to again, so what is left is to say whose text this is.
#[cfg(unix)]
#[test]
fn a_file_that_only_git_reads_as_old_is_named_with_its_own_way_out() {
    let sb = Sandbox::new();
    let root = repo(&sb, Stuck::Changed);
    write(&root, ".git/info/attributes", "ro/x.yml filter=notes\n");
    sb.git(&root, &["config", "filter.notes.clean", "sed '/^#/d'"]);
    write(&root, "ro/x.yml", "old text\n# note\n");
    sb.git(&root, &["add", "ro/x.yml"]);
    assert!(clean(&sb, &root));
    let (opts, _) = wrapped(&sb, "closes", "switch", "chmod 555 ro", "chmod 755 ro");
    let said = left(&root, &opts);
    assert!(said.starts_with(&format!("{WAITS}ro/x.yml. ")), "{said}");
    assert!(said.contains(" Delete ro/x.yml if you did not"), "{said}");
    assert!(!said.contains("Make the folder writable"), "{said}");
    assert!(held_up(&sb, &root).contains("whether you changed ro/x.yml"));
    assert_eq!(text(&root, "ro/x.yml"), "old text\n# note\n");
    fs::remove_file(root.join("ro/x.yml")).unwrap();
    finishes(&sb, &root);
    assert_eq!(text(&root, "ro/x.yml"), "new text\n");
}

// The second time everything is staged, the stuck file with its old text included.
#[test]
fn what_is_done_elsewhere_during_the_wait_stays() {
    for all_staged in [false, true] {
        let sb = Sandbox::new();
        let root = repo(&sb, Stuck::Changed);
        write(&root, "gone.yml", "gone\n");
        sb.commit_all(&root, "only on main");
        let held = hold(&root, Stuck::Changed, &mut Vec::new());
        left(&root, &sb.options());
        fs::remove_file(root.join("z.yml")).unwrap();
        write(&root, "a/a.txt", "main\n");
        write(&root, "gone.yml", "gone\n");
        write(&root, "own.yml", "mine\n");
        sb.git(&root, &["add", if all_staged { "-A" } else { "own.yml" }]);
        held_up(&sb, &root);
        drop(held);
        settle_move(&root, &sb.options()).unwrap();
        let want = match all_staged {
            true => "M  a/a.txt\nA  gone.yml\nA  own.yml\nD  z.yml\n",
            false => " M a/a.txt\nA  own.yml\n D z.yml\n?? gone.yml\n",
        };
        assert_eq!(sb.git(&root, &["status", "--porcelain"]), want);
        assert_eq!(text(&root, "a/a.txt"), "main\n");
        assert_eq!(text(&root, "ro/x.yml"), "new text\n");
        assert_eq!(records(&sb, &root), "");
    }
}

#[test]
fn an_edit_ends_the_wait() {
    let sb = Sandbox::new();
    let root = repo(&sb, Stuck::Changed);
    let held = hold(&root, Stuck::Changed, &mut Vec::new());
    left(&root, &sb.options());
    write(&root, "ro/x.yml", "mine\n");
    commit_all(&root, "m", &sb.options()).unwrap().unwrap();
    drop(held);
    let names = sb.git(&root, &["show", "--name-only", "--format=", "HEAD"]);
    assert_eq!(names, "ro/x.yml\n");
    assert_eq!(text(&root, "ro/x.yml"), "mine\n");
    assert_eq!(records(&sb, &root), "");
}

#[cfg(unix)]
#[test]
fn an_old_and_a_new_file_that_are_stuck_both_come_right() {
    for old_first in [true, false] {
        let sb = Sandbox::new();
        let root = repo(&sb, Stuck::Old);
        write(&root, "rn/keep.yml", "keep\n");
        sb.commit_all(&root, "rn");
        sb.git(&root, &["switch", "-q", "feature"]);
        write(&root, "rn/keep.yml", "keep\n");
        write(&root, "rn/n.yml", "new\n");
        sb.commit_all(&root, "rn");
        sb.git(&root, &["switch", "-q", "main"]);
        let old = ModeGuard::set(root.join("ro"), 0o555);
        let new = ModeGuard::set(root.join("rn"), 0o555);
        let said = left(&root, &sb.options());
        assert!(said.starts_with(&format!("{WAITS}rn/n.yml. ")), "{said}");
        assert_eq!(records(&sb, &root), format!("{LEFT}{MOVING}"));
        let (first, second, waits_for, record) = match old_first {
            true => (&old, &new, "rn/n.yml", MOVING),
            false => (&new, &old, "ro/x.yml", LEFT),
        };
        first.restore();
        let why = held_up(&sb, &root);
        assert!(why.contains(waits_for), "{why}");
        assert_eq!(records(&sb, &root), record);
        second.restore();
        finishes(&sb, &root);
        assert_eq!(text(&root, "rn/n.yml"), "new\n");
        assert!(!root.join("ro/x.yml").exists());
    }
}

#[cfg(unix)]
#[test]
fn a_held_lock_after_a_switch_holds_commits_up() {
    let sb = Sandbox::new();
    let root = repo(&sb, Stuck::New);
    sb.fake_tool(
        "repo/.git/hooks",
        "post-checkout",
        "#!/bin/sh\n: > .git/index.lock\n",
    );
    let held = hold(&root, Stuck::New, &mut Vec::new());
    let said = left(&root, &sb.options());
    drop(held);
    assert!(said.starts_with(WAITS), "{said}");
    let why = held_up(&sb, &root);
    assert!(why.starts_with("The last branch switch is done, "), "{why}");
    assert!(why.contains("index.lock"), "{why}");
    fs::remove_file(root.join(".git/index.lock")).unwrap();
    finishes(&sb, &root);
    assert_eq!(text(&root, "ro/x.yml"), "new text\n");
}

#[cfg(unix)]
#[test]
fn a_hook_that_deletes_a_file_does_not_stop_a_switch() {
    let sb = Sandbox::new();
    let root = repo(&sb, Stuck::New);
    sb.fake_tool(
        "repo/.git/hooks",
        "post-checkout",
        "#!/bin/sh\nrm a/a.txt && : > .git/deleted\n",
    );
    assert_eq!(to_feature(&root, &sb.options()).unwrap().left, None);
    assert!(root.join(".git/deleted").exists(), "the hook did not run");
    assert_eq!(text(&root, "a/a.txt"), "feature\n");
    finishes(&sb, &root);
}

// The hook brings the old file back. It goes again, but its record can't be deleted.
#[cfg(unix)]
#[test]
fn a_clean_up_that_failed_does_not_blame_a_file() {
    let sb = Sandbox::new();
    let root = repo(&sb, Stuck::Old);
    let hook = "#!/bin/sh\nrm a/a.txt\necho 'old text' > ro/x.yml\n";
    sb.fake_tool("repo/.git/hooks", "post-checkout", hook);
    let on = "-d refs/worktree/apinata-left";
    let (opts, _) = wrapped(&sb, "keeps", on, "echo broken >&2; exit 1", ":");
    let said = left(&root, &opts);
    let start = "The switch to feature is done, and every file of it is written. ";
    assert!(said.starts_with(start) && said.contains("broken"), "{said}");
    assert!(!said.contains("could not be written"), "{said}");
    assert_eq!(text(&root, "a/a.txt"), "feature\n");
    finishes(&sb, &root);
}

#[cfg(unix)]
#[test]
fn a_switch_nobody_can_check_is_finished_too() {
    let sb = Sandbox::new();
    let root = repo(&sb, Stuck::New);
    let opts = fails_after(&sb, "--untracked-files=no");
    assert_eq!(to_feature(&root, &opts).unwrap().left, None);
    finishes(&sb, &root);
}

// Measures what the check before a switch costs where starting git is slow.
#[cfg(windows)]
#[test]
fn a_switch_between_distant_branches_tells_its_time() {
    use std::time::Instant;
    let sb = Sandbox::new();
    let root = repo(&sb, Stuck::Old);
    for (name, body) in [("feature", "feature"), ("main", "main")] {
        sb.git(&root, &["switch", "-q", name]);
        for i in 0..300 {
            write(&root, &format!("many/{i}.yml"), &format!("{body} {i}\n"));
        }
        sb.commit_all(&root, "many");
    }
    let begun = Instant::now();
    sb.git(&root, &["switch", "-q", "feature"]);
    let plain = begun.elapsed().as_millis();
    sb.git(&root, &["switch", "-q", "main"]);
    let begun = Instant::now();
    to_feature(&root, &sb.options()).unwrap();
    let ours = begun.elapsed().as_millis();
    tell(&format!(
        "300 files: git {plain} ms, switch_branch {ours} ms"
    ));
    assert_eq!(text(&root, "many/7.yml"), "feature 7\n");
}

#[cfg(unix)]
#[test]
fn a_switch_with_a_stuck_file_keeps_the_submodule_right() {
    let sb = Sandbox::new();
    let root = repo(&sb, Stuck::Changed);
    let lib = sb.repo("lib");
    write(&lib, "f", "1\n");
    sb.commit_all(&lib, "1");
    let add = ["-c", "protocol.file.allow=always", "submodule", "add", "-q"];
    sb.git(&root, &[&add[..], &[lib.to_str().unwrap(), "sub"]].concat());
    sb.commit_all(&root, "sub");
    sb.git(&root, &["switch", "-q", "feature"]);
    sb.git(&root, &["merge", "-q", "-m", "sub", "main"]);
    write(&root, "sub/f", "2\n");
    sb.commit_all(&root.join("sub"), "2");
    sb.commit_all(&root, "newer sub");
    sb.git(&root, &["config", "submodule.recurse", "true"]);
    sb.git(&root, &["switch", "-q", "main"]);
    assert_eq!(text(&root, "sub/f"), "1\n");
    let held = hold(&root, Stuck::Changed, &mut Vec::new());
    left(&root, &sb.options());
    drop(held);
    finishes(&sb, &root);
    assert_eq!(text(&root, "sub/f"), "2\n");
}
