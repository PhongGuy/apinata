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

fn listed(sb: &Sandbox, col: &Path, args: &[&str]) -> Vec<String> {
    let text = sb.git(col, args);
    text.split_terminator('\0').map(str::to_owned).collect()
}

fn in_commit(sb: &Sandbox, col: &Path) -> Vec<String> {
    listed(sb, col, &["ls-tree", "-r", "-z", "--name-only", "HEAD"])
}

/// `main` has `Foo.yml`. `side` and `clash` add `foo.yml`, and `clash` conflicts with `main` in
/// `b.txt`. `plain` only adds `other.yml`.
fn branched(sb: &Sandbox) -> PathBuf {
    let col = base_with(sb, &[("b.txt", Some("base\n"))]);
    let twin = ("foo.yml", Some("theirs\n"));
    for (branch, edits) in [
        ("side", vec![twin]),
        ("clash", vec![twin, ("b.txt", Some("clash\n"))]),
        ("plain", vec![("other.yml", Some("theirs\n"))]),
    ] {
        sb.git(&col, &["switch", "-q", "-c", branch, "main"]);
        edit(sb, &col, &edits);
    }
    sb.git(&col, &["switch", "-q", "main"]);
    let mine = [("Foo.yml", Some("mine\n")), ("b.txt", Some("main\n"))];
    edit(sb, &col, &mine);
    col
}

/// Stop at the conflict in `b.txt` that `args` runs into, and resolve it by hand.
fn resolved(sb: &Sandbox, col: &Path, args: &[&str]) {
    sb.git_fails(col, args);
    write(col, "b.txt", "resolved by hand\n");
    sb.git(col, &["add", "b.txt"]);
}

fn staged_pair() -> String {
    "Nothing was committed: Foo.yml and foo.yml are both in git's index and are the same file on \
     this computer's disk. Don't delete, rename or abort anything here; see the guide."
        .to_owned()
}

#[test]
fn a_pair_git_staged_is_left_alone() {
    type Do = fn(&Sandbox, &Path);
    let rows: [(&str, Do); 6] = [
        ("merge", |sb, c| {
            sb.git(c, &["merge", "-q", "--no-commit", "--no-ff", "side"]);
        }),
        ("merge with a conflict", |sb, c| {
            resolved(sb, c, &["merge", "-q", "clash"]);
        }),
        // An open conflict has a text of its own; the pair must be told first.
        ("merge, conflict still open", |sb, c| {
            sb.git_fails(c, &["merge", "-q", "clash"]);
        }),
        ("squash", |sb, c| {
            sb.git(c, &["merge", "-q", "--squash", "side"]);
        }),
        ("cherry-pick -n", |sb, c| {
            sb.git(c, &["cherry-pick", "-n", "side"]);
        }),
        ("rebase", |sb, c| {
            sb.git(c, &["switch", "-q", "clash"]);
            resolved(sb, c, &["rebase", "-q", "main"]);
        }),
    ];
    for (name, bring) in rows {
        let sb = Sandbox::new();
        let col = branched(&sb);
        if !ignores_case(&col) {
            return;
        }
        bring(&sb, &col);
        let state = || {
            let staged = sb.git(&col, &["ls-files", "-s"]);
            (rev(&sb, &col, "HEAD"), staged, snapshot(&col))
        };
        let before = state();
        assert!(before.1.contains("\tFoo.yml") && before.1.contains("\tfoo.yml"));
        // The second time matters: a name taken out by the first would now be deleted for all.
        for time in 1..=2 {
            let got = commit_all(&col, "m", &sb.options());
            assert_eq!(told(got), staged_pair(), "{name}, time {time}");
            assert_eq!(state(), before, "{name}, time {time}");
        }
    }
}

// The steps are the guide's, so they are proved here.
#[test]
fn the_guides_steps_finish_an_open_merge() {
    for rebase in [false, true] {
        let sb = Sandbox::new();
        let col = branched(&sb);
        if !ignores_case(&col) {
            return;
        }
        if rebase {
            sb.git(&col, &["switch", "-q", "clash"]);
            resolved(&sb, &col, &["rebase", "-q", "main"]);
        } else {
            sb.git(&col, &["merge", "-q", "--no-commit", "--no-ff", "side"]);
        }
        told(commit_all(&col, "m", &sb.options()));
        sb.git(&col, &["mv", "Foo.yml", "Foo-2.yml"]);
        sb.git(&col, &["restore", "Foo-2.yml", "foo.yml"]);
        if rebase {
            sb.git(&col, &["-c", "core.editor=true", "rebase", "--continue"]);
            assert_eq!(sb.git(&col, &["branch", "--show-current"]), "clash\n");
            assert_eq!(rev(&sb, &col, "HEAD^"), rev(&sb, &col, "main"));
        } else {
            let mine = rev(&sb, &col, "HEAD");
            sb.git(&col, &["commit", "-q", "-m", "Rename Foo.yml"]);
            let parents = [rev(&sb, &col, "HEAD^1"), rev(&sb, &col, "HEAD^2")];
            assert_eq!(parents, [mine, rev(&sb, &col, "side")]);
        }
        assert_eq!(sb.git(&col, &["show", "HEAD:Foo-2.yml"]), "mine\n");
        assert_eq!(sb.git(&col, &["show", "HEAD:foo.yml"]), "theirs\n");
        assert!(clean(&sb, &col));
        assert!(commit_all(&col, "m", &sb.options()).unwrap().is_none());
    }
}

#[test]
fn an_open_merge_without_a_pair_still_commits() {
    let sb = Sandbox::new();
    let col = branched(&sb);
    let (mine, plain) = (rev(&sb, &col, "main"), rev(&sb, &col, "plain"));
    sb.git(&col, &["merge", "-q", "--no-commit", "--no-ff", "plain"]);
    assert!(commit_all(&col, "m", &sb.options()).unwrap().is_some());
    let parents = [rev(&sb, &col, "HEAD^1"), rev(&sb, &col, "HEAD^2")];
    assert_eq!(parents, [mine, plain]);
    let want = [
        "Foo.yml",
        "a.txt",
        "b.txt",
        "opencollection.yml",
        "other.yml",
    ];
    assert_eq!(in_commit(&sb, &col), want);
    assert!(clean(&sb, &col));
}

/// A rename that git takes for a new file beside the old one.
struct Rename {
    files: &'static [&'static str],
    from: &'static str,
    to: &'static str,
    third: &'static str,
    /// `core.ignorecase` says that this disk minds case.
    stale: bool,
}

const RENAMES: [Rename; 4] = [
    Rename {
        files: &[UPPER],
        from: UPPER,
        to: LOWER,
        third: "third.yml",
        stale: false,
    },
    Rename {
        files: &["\u{c9}/x.yml", "\u{c9}/y.yml"],
        from: "\u{c9}",
        to: "\u{e9}",
        third: "third",
        stale: false,
    },
    // Here git lists the new name before the old one.
    Rename {
        files: &["\u{437}\u{430}\u{43a}\u{430}\u{437}.yml"],
        from: "\u{437}\u{430}\u{43a}\u{430}\u{437}.yml",
        to: "\u{417}\u{430}\u{43a}\u{430}\u{437}.yml",
        third: "third.yml",
        stale: false,
    },
    Rename {
        files: &["Foo.yml"],
        from: "Foo.yml",
        to: "foo.yml",
        third: "third.yml",
        stale: true,
    },
];

impl Rename {
    /// The files once `from` is called `name`.
    fn files_at(&self, name: &str) -> Vec<String> {
        let moved = |file: &&str| file.replacen(self.from, name, 1);
        self.files.iter().map(moved).collect()
    }
}

/// Rename through a third name: a disk may keep the old spelling when only the case changes.
fn respell(col: &Path, from: &str, to: &str) {
    fs::rename(col.join(from), col.join("between")).unwrap();
    fs::rename(col.join("between"), col.join(to)).unwrap();
}

fn index(sb: &Sandbox, col: &Path) -> Vec<String> {
    listed(sb, col, &["ls-files", "-z"])
}

/// A clone in which the rename, an edit of the first file and a new file were refused; `None`
/// where the disk keeps both names.
fn refused_rename(row: &Rename) -> Option<(Sandbox, PathBuf)> {
    let sb = Sandbox::new();
    let base: Vec<_> = row.files.iter().map(|f| (*f, Some("base\n"))).collect();
    let col = base_with(&sb, &base);
    if !ignores_case(&col) {
        return None;
    }
    if row.stale {
        sb.git(&col, &["config", "core.ignorecase", "false"]);
    }
    let (local, mut staged) = (rev(&sb, &col, "HEAD"), index(&sb, &col));
    respell(&col, row.from, row.to);
    let new = row.files_at(row.to);
    write(&col, &new[0], "edited\n");
    write(&col, "unrelated.txt", "new\n");
    let (from, to) = (row.from, row.to);
    assert_eq!(
        told(commit_all(&col, "m", &sb.options())),
        format!(
            "Nothing was committed: {from} and {to} are the same name on this computer's disk, \
             and such a rename can't be sent to your team. Go back to {from} or choose another \
             name, then try again."
        )
    );
    assert_eq!(rev(&sb, &col, "HEAD"), local);
    staged.push("unrelated.txt".to_owned());
    staged.sort();
    assert_eq!(index(&sb, &col), staged, "only the new names are out");
    let old = format!(":{}", row.files[0]);
    assert_eq!(sb.git(&col, &["show", &old]), "edited\n");
    assert_eq!(fs::read_to_string(col.join(&new[0])).unwrap(), "edited\n");
    Some((sb, col))
}

#[test]
fn a_rename_git_can_not_follow_is_not_committed() {
    for row in &RENAMES {
        let Some((sb, col)) = refused_rename(row) else {
            return;
        };
        // Trying again without a change is refused again, and nothing piles up.
        let staged = index(&sb, &col);
        told(commit_all(&col, "m", &sb.options()));
        assert_eq!(index(&sb, &col), staged);
    }
}

#[test]
fn renaming_back_or_to_a_third_name_commits() {
    for row in &RENAMES {
        for name in [row.from, row.third] {
            let Some((sb, col)) = refused_rename(row) else {
                return;
            };
            respell(&col, row.to, name);
            assert!(commit_all(&col, "m", &sb.options()).unwrap().is_some());
            let files = row.files_at(name);
            let mut want = files.clone();
            want.extend(["a.txt", "opencollection.yml", "unrelated.txt"].map(str::to_owned));
            want.sort();
            assert_eq!(in_commit(&sb, &col), want);
            let edited = format!("HEAD:{}", files[0]);
            assert_eq!(sb.git(&col, &["show", &edited]), "edited\n");
            assert!(clean(&sb, &col), "{name}");
        }
    }
}

#[test]
fn a_plain_case_rename_still_commits_its_edit() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[("Foo.yml", Some("base\n"))]);
    if !ignores_case(&col) {
        return;
    }
    respell(&col, "Foo.yml", "foo.yml");
    write(&col, "foo.yml", "edited\n");
    assert!(commit_all(&col, "m", &sb.options()).unwrap().is_some());
    // Git keeps the old spelling, so the pair never arises.
    assert_eq!(
        in_commit(&sb, &col),
        ["Foo.yml", "a.txt", "opencollection.yml"]
    );
    assert_eq!(sb.git(&col, &["show", "HEAD:Foo.yml"]), "edited\n");
}

#[test]
fn an_added_accent_is_an_ordinary_rename() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[("Cafe.yml", Some("base\n"))]);
    fs::rename(col.join("Cafe.yml"), col.join("Caf\u{e9}.yml")).unwrap();
    assert!(commit_all(&col, "m", &sb.options()).unwrap().is_some());
    let want = ["Caf\u{e9}.yml", "a.txt", "opencollection.yml"];
    assert_eq!(in_commit(&sb, &col), want);
}

#[test]
fn my_own_rename_during_a_merge_is_taken_out() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[(UPPER, Some("mine\n"))]);
    if !ignores_case(&col) {
        return;
    }
    sb.git(&col, &["switch", "-q", "-c", "plain"]);
    edit(&sb, &col, &[("other.yml", Some("theirs\n"))]);
    sb.git(&col, &["switch", "-q", "main"]);
    let local = rev(&sb, &col, "HEAD");
    sb.git(&col, &["merge", "-q", "--no-commit", "--no-ff", "plain"]);
    let before = index(&sb, &col);
    assert!(before.contains(&"other.yml".to_owned()));
    respell(&col, UPPER, LOWER);
    let text = told(commit_all(&col, "m", &sb.options()));
    let start = format!("Nothing was committed: {UPPER} and {LOWER} are the same name");
    assert!(text.starts_with(&start), "{text}");
    assert_eq!(rev(&sb, &col, "HEAD"), local);
    assert_eq!(
        index(&sb, &col),
        before,
        "what the merge brought stays staged"
    );
    assert!(col.join(".git/MERGE_HEAD").exists());
}

// Left staged, my rename would pass for one that git staged and be refused from then on.
#[test]
fn a_failing_env_check_still_takes_my_rename_out() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[(UPPER, Some("mine\n"))]);
    if !ignores_case(&col) {
        return;
    }
    sb.git(&col, &["switch", "-q", "-c", "env"]);
    edit(&sb, &col, &[(".env", Some("A=1\n"))]);
    sb.git(&col, &["switch", "-q", "main"]);
    let local = rev(&sb, &col, "HEAD");
    sb.git(&col, &["merge", "-q", "--no-commit", "--no-ff", "env"]);
    let before = index(&sb, &col);
    assert!(before.contains(&UPPER.to_owned()));
    write(&col, ".env", "A=2\n");
    respell(&col, UPPER, LOWER);
    for time in 1..=2 {
        let text = told(commit_all(&col, "m", &sb.options()));
        let start = "Nothing was committed: .env, which may hold secrets, differs from the one";
        assert!(text.starts_with(start), "time {time}: {text}");
        assert_eq!(
            index(&sb, &col),
            before,
            "time {time}: only my new name is out"
        );
    }
    assert_eq!(rev(&sb, &col, "HEAD"), local);
}
