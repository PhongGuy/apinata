//! Two names in the repository that are one file on a disk that ignores case: sync stops and
//! names both, and nothing is changed or deleted for the team.

use super::half_done::snapshot;
use super::*;
use crate::git_support::SCRUBBED;
use crate::team_auth::TOKEN;

use std::fmt::{Debug, Display};
use std::io::Write as _;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use apinata_core::commit_all;
use apinata_core::team::{Block, Identity, Role, TeamAuth, TeamConfig, TeamState, TeamSync};

const UPPER: &str = "\u{c9}.yml";
const LOWER: &str = "\u{e9}.yml";

/// A teammate whose disk keeps all names apart commits `files` (`None` deletes) to origin's
/// `main`, made without a disk that may not hold them. Returns the new tip.
fn theirs(sb: &Sandbox, files: &[(&str, Option<&str>)]) -> String {
    let mut input = String::from(
        "commit refs/heads/main\ncommitter T <t@example.com> 1 +0000\ndata 1\nx\n\
         from refs/heads/main^0\n",
    );
    for (path, text) in files {
        input.push_str(&match text {
            Some(text) => format!("M 100644 inline {path}\ndata {}\n{text}\n", text.len()),
            None => format!("D {path}\n"),
        });
    }
    let origin = sb.path().join("origin.git");
    let mut git = Command::new("git");
    git.args(["-c", "core.ignorecase=false", "fast-import", "--quiet"])
        .current_dir(&origin)
        .envs(sb.env())
        .stdin(Stdio::piped());
    for name in SCRUBBED {
        git.env_remove(name);
    }
    let mut child = git.spawn().unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(input.as_bytes()).unwrap();
    drop(stdin);
    assert!(child.wait().unwrap().success(), "fast-import");
    rev(sb, &origin, "refs/heads/main")
}

/// A new clone of origin, with `main` checked out as far as this disk can hold it.
fn fresh(sb: &Sandbox) -> PathBuf {
    let origin = sb.path().join("origin.git");
    let args = ["clone", "-q", origin.to_str().unwrap(), "fresh"];
    sb.git(sb.path(), &args);
    sb.path().join("fresh")
}

fn ignores_case(col: &Path) -> bool {
    col.join(".GIT").exists()
}

/// The text of the refusal.
fn told<T: Debug, E: Display>(got: Result<T, E>) -> String {
    match got {
        Err(e) => e.to_string(),
        Ok(done) => panic!("expected a refusal, got {done:?}"),
    }
}

fn in_head(first: &str, second: &str) -> String {
    format!(
        "{first} and {second} are the same file on this computer's disk. Team sync stopped so \
         that neither is lost. Don't rename or delete them here; see the guide."
    )
}

fn start(sb: &Sandbox, col: &Path, role: Role) -> TeamSync {
    let config = TeamConfig::new(
        col.to_path_buf(),
        sb.path().join("copies"),
        TeamAuth::new("http://127.0.0.1:9", TOKEN),
        Identity::new("Ada", "ada@example.com"),
        role,
    )
    .base_options(sb.options())
    .debounce_unclamped(Duration::from_millis(50));
    TeamSync::start(config, Box::new(|_| {}))
}

/// Wait until sync is up to date (`None`) or stopped with exactly this text.
fn wait_for(sync: &TeamSync, blocked: Option<&str>) {
    let begun = Instant::now();
    loop {
        let status = sync.status();
        let there = match (&status.state, blocked) {
            (TeamState::Blocked(Block::Failed { message }), Some(text)) => message == text,
            (TeamState::Idle, None) => status.unpushed == 0,
            _ => false,
        };
        if there {
            return;
        }
        assert!(
            begun.elapsed() < Duration::from_secs(20),
            "wanted {blocked:?}, got {status:?}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_pair_in_head_is_never_committed() {
    type Do = fn(&Path);
    let nothing: Do = |_| {};
    let rows: [(&str, &str, Do, &str, &str); 7] = [
        ("Foo.yml", "foo.yml", nothing, "Foo.yml", "foo.yml"),
        (
            "Foo.yml",
            "foo.yml",
            |c| fs::write(c.join("foo.yml"), "edited\n").unwrap(),
            "Foo.yml",
            "foo.yml",
        ),
        (
            "Foo.yml",
            "foo.yml",
            |c| fs::remove_file(c.join("foo.yml")).unwrap(),
            "Foo.yml",
            "foo.yml",
        ),
        (
            "Foo.yml",
            "foo.yml",
            |c| fs::rename(c.join("foo.yml"), c.join("other.yml")).unwrap(),
            "Foo.yml",
            "foo.yml",
        ),
        ("A/x.yml", "a", nothing, "A", "a"),
        ("A", "a/x.yml", nothing, "A", "a"),
        (UPPER, LOWER, nothing, UPPER, LOWER),
    ];
    for (at, (one, two, change, first, second)) in rows.into_iter().enumerate() {
        let sb = Sandbox::new();
        base_with(&sb, &[]);
        let tip = theirs(&sb, &[(one, Some("one\n")), (two, Some("two\n"))]);
        let col = fresh(&sb);
        if !ignores_case(&col) {
            return;
        }
        change(&col);
        let before = (snapshot(&col), sb.git(&col, &["ls-files", "-s"]));
        let got = commit_all(&col, "m", &sb.options());
        assert_eq!(told(got), in_head(first, second), "row {at}");
        assert_eq!(rev(&sb, &col, "HEAD"), tip, "row {at}");
        let after = (snapshot(&col), sb.git(&col, &["ls-files", "-s"]));
        assert_eq!(after, before, "row {at}");
    }
}

#[test]
fn a_stale_ignorecase_setting_does_not_matter_to_a_commit() {
    let sb = Sandbox::new();
    base_with(&sb, &[]);
    let pair = [("Foo.yml", Some("one\n")), ("foo.yml", Some("two\n"))];
    let tip = theirs(&sb, &pair);
    let col = fresh(&sb);
    if !ignores_case(&col) {
        return;
    }
    sb.git(&col, &["config", "core.ignorecase", "false"]);
    let got = commit_all(&col, "m", &sb.options());
    assert_eq!(told(got), in_head("Foo.yml", "foo.yml"));
    assert_eq!(rev(&sb, &col, "HEAD"), tip);
}

#[test]
fn a_new_repository_without_a_commit_still_commits() {
    let sb = Sandbox::new();
    let col = sb.repo("new");
    write(&col, "a.txt", "a\n");
    assert!(commit_all(&col, "m", &sb.options()).unwrap().is_some());
}

// The steps are the guide's, so they are proved here.
#[test]
fn a_pair_in_head_blocks_sync_until_the_guides_steps_are_done() {
    for (one, two, moved, to, kept) in [
        ("Foo.yml", "foo.yml", "Foo.yml", "Foo-2.yml", "foo.yml"),
        ("A/x.yml", "a", "a", "a-2", "A"),
    ] {
        let sb = Sandbox::new();
        base_with(&sb, &[]);
        let tip = theirs(&sb, &[(one, Some("one\n")), (two, Some("two\n"))]);
        let col = fresh(&sb);
        if !ignores_case(&col) {
            return;
        }
        let origin = sb.path().join("origin.git");
        let sync = start(&sb, &col, Role::Write);
        let text = if one == "Foo.yml" {
            in_head("Foo.yml", "foo.yml")
        } else {
            in_head("A", "a")
        };
        wait_for(&sync, Some(&text));
        assert_eq!(rev(&sb, &origin, "refs/heads/main"), tip);
        sb.git(&col, &["mv", moved, to]);
        sb.git(&col, &["restore", to, kept]);
        sb.git(&col, &["commit", "-q", "-m", "Rename one"]);
        sync.retry();
        wait_for(&sync, None);
        assert!(clean(&sb, &col), "{one}");
        // Only the rename was sent, and both texts are still there.
        let sent = sb.git(&origin, &["show", "--name-status", "--format=", "main"]);
        assert_eq!(sent, format!("R100\t{moved}\t{to}\n"));
        let texts = [one, two].map(|name| {
            let name = if name == moved { to } else { name };
            fs::read_to_string(col.join(name)).unwrap()
        });
        assert_eq!(texts, ["one\n", "two\n"]);
    }
}
