//! Switching branch while a file cannot be removed, changed or created here: its folder is closed
//! on Unix, and on Windows another program holds the file or the folder takes no new one.

use crate::git_support::{SCRUBBED, Sandbox, write};
use crate::git_sync::rev;
#[cfg(unix)]
use crate::git_sync::wrapped;

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use apinata_core::{GitOptions, SwitchError, Switched, branches, switch_branch};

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
fn hold(root: &Path, _: Stuck) -> Held {
    crate::common::ModeGuard::set(root.join("ro"), 0o555)
}

#[cfg(windows)]
struct Held {
    _file: Option<fs::File>,
    folder: Option<PathBuf>,
}

/// Everyone, in every language of Windows.
#[cfg(windows)]
const EVERYONE: &str = "*S-1-1-0";

/// A program that lets others read and write the file but not delete it, or a folder in which
/// nobody may make a file.
#[cfg(windows)]
fn hold(root: &Path, stuck: Stuck) -> Held {
    use std::os::windows::fs::OpenOptionsExt as _;
    if stuck == Stuck::New {
        let folder = root.join("ro");
        let rule = format!("{EVERYONE}:(WD)");
        let out = Command::new("icacls")
            .arg(&folder)
            .args(["/deny", &rule])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        return Held {
            _file: None,
            folder: Some(folder),
        };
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
                .args(["/remove:d", EVERYONE])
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

/// Run git without requiring success, and add its exit code and words to `log`.
fn measured(sb: &Sandbox, root: &Path, args: &[&str], log: &mut Vec<String>) -> Output {
    let mut cmd = Command::new("git");
    cmd.args(args).current_dir(root).envs(sb.env());
    for name in SCRUBBED {
        cmd.env_remove(name);
    }
    let out = cmd.output().unwrap();
    log.push(format!(
        "git {}: exit {:?}, stdout {:?}, stderr {:?}",
        args.join(" "),
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    ));
    out
}

/// Every file in `ro` with its text, named as the disk names it.
fn on_disk(root: &Path) -> String {
    let mut files: Vec<String> = fs::read_dir(root.join("ro"))
        .unwrap()
        .map(|entry| {
            let path = entry.unwrap().path();
            let text = fs::read_to_string(&path);
            format!("{:?} {text:?}", path.file_name().unwrap())
        })
        .collect();
    files.sort();
    files.join(", ")
}

// What the recorded switch rests on: git says that it switched, and the next commit of everything
// would send the old state to the new branch.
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
        let sb = Sandbox::new();
        let root = repo(&sb, stuck);
        if stuck == Stuck::Case && !ignores_case(&root) {
            tell("stuck file, Case: NOT MEASURED, this disk tells upper from lower case");
            continue;
        }
        let mut log = vec![format!("before the switch, in ro: {}", on_disk(&root))];
        let held = hold(&root, stuck);
        let mut git = |args: &[&str]| {
            let out = measured(&sb, &root, args, &mut log);
            (
                out.status.code(),
                String::from_utf8_lossy(&out.stdout).into_owned(),
            )
        };
        git(&["--version"]);
        let (code, _) = git(&["switch", "-q", "feature"]);
        let (_, head) = git(&["symbolic-ref", "--short", "HEAD"]);
        let (_, status) = git(&["status", "--porcelain"]);
        git(&["ls-files", "--stage"]);
        git(&["diff", "--cached", "--name-status"]);
        git(&["add", "-A"]);
        let (_, index) = git(&["diff", "--cached", "--name-status"]);
        log.push(format!("after the switch, in ro: {}", on_disk(&root)));
        drop(held);
        let got = (code, head.as_str(), status.as_str(), index.as_str());
        let expected = (Some(0), "feature\n", shown, staged);
        let verdict = if got == expected {
            "as expected"
        } else {
            "DIFFERENT"
        };
        log.push(format!("(exit, HEAD, status, staged): {got:?}"));
        log.push(format!("{verdict}, expected: {expected:?}"));
        let begin = format!("stuck file, {stuck:?}: ");
        tell(&format!("{begin}{}", log.join(&format!("\n{begin}"))));
        if got != expected {
            wrong.push(format!("{stuck:?}: {got:?}"));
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
