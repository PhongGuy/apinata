//! Two names in the repository that are one file on a disk that ignores case: sync stops and
//! names both, and nothing is changed or deleted for the team.

use super::half_done::{marked, snapshot, text};
use super::*;
use crate::git_support::SCRUBBED;
use crate::team_auth::TOKEN;

use std::collections::BTreeMap;
use std::fmt::{Debug, Display};
use std::io::Write as _;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use apinata_core::team::{
    Block, Identity, Role, SyncFailure, TeamAuth, TeamConfig, TeamState, TeamSync, classify,
};
use apinata_core::{commit_all, squash_unpushed};

const UPPER: &str = "\u{c9}.yml";
const LOWER: &str = "\u{e9}.yml";

/// A teammate whose disk keeps all names apart commits `files` (`None` deletes) to origin's
/// `main`, made without a disk that may not hold them. Returns the new tip.
pub(super) fn theirs(sb: &Sandbox, files: &[(&str, Option<&str>)]) -> String {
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

/// The guide's steps up to the commit: `from` becomes `to`, and both files get their own text back.
/// The one file on disk may hold the text of `kept`, and git can take it for `to` when size and
/// time agree, so it is deleted first.
fn part(sb: &Sandbox, col: &Path, from: &str, to: &str, kept: &str) {
    sb.git(col, &["mv", from, to]);
    fs::remove_file(col.join(to)).unwrap();
    sb.git(col, &["restore", to, kept]);
}

pub(super) fn ignores_case(col: &Path) -> bool {
    col.join(".GIT").exists()
}

/// The text of the refusal.
pub(super) fn told<T: Debug, E: Display>(got: Result<T, E>) -> String {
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

pub(super) fn start(sb: &Sandbox, col: &Path, role: Role) -> TeamSync {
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
pub(super) fn wait_for(sync: &TeamSync, blocked: Option<&str>) {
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
            begun.elapsed() < Duration::from_secs(60),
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
        part(&sb, &col, moved, to, kept);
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

// Windows has no inode or change time for git to compare. This clone is told to do without them
// too, and its index is made newer than both files, as it is after a slower clone.
#[test]
fn the_guides_steps_give_two_files_of_one_size_and_time_their_own_text() {
    let sb = Sandbox::new();
    base_with(&sb, &[]);
    let pair = [("Foo.yml", Some("one\n")), ("foo.yml", Some("two\n"))];
    theirs(&sb, &pair);
    let col = fresh(&sb);
    if !ignores_case(&col) {
        return;
    }
    sb.git(&col, &["config", "core.trustctime", "false"]);
    sb.git(&col, &["config", "core.checkStat", "minimal"]);
    let index = fs::File::options()
        .write(true)
        .open(col.join(".git/index"))
        .unwrap();
    let later = std::time::SystemTime::now() + std::time::Duration::from_secs(3);
    index.set_modified(later).unwrap();
    drop(index);
    std::thread::sleep(std::time::Duration::from_millis(1100));

    part(&sb, &col, "Foo.yml", "Foo-2.yml", "foo.yml");

    assert_eq!(text(&col, "Foo-2.yml"), "one\n");
    assert_eq!(text(&col, "foo.yml"), "two\n");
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
        part(&sb, &col, "Foo.yml", "Foo-2.yml", "foo.yml");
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

fn own_rename(from: &str, to: &str) -> String {
    format!(
        "Nothing was committed: {from} and {to} are the same name on this computer's disk, and \
         such a rename can't be sent to your team. Go back to {from} or choose another name, then \
         try again."
    )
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
    let said = told(commit_all(&col, "m", &sb.options()));
    assert_eq!(said, own_rename(row.from, row.to));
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

/// The clone's HEAD and its index with every id.
fn kept(sb: &Sandbox, col: &Path) -> (String, String) {
    (rev(sb, col, "HEAD"), sb.git(col, &["ls-files", "-s"]))
}

// Taken out, the file would be missing from the next commit, under the name the team has.
#[test]
fn a_respelled_file_that_git_staged_stays_staged() {
    for bring in [
        &["merge", "-q", "--no-commit", "--no-ff", "side"][..],
        &["cherry-pick", "-n", "side"],
    ] {
        let sb = Sandbox::new();
        let col = base_with(&sb, &[]);
        if !ignores_case(&col) {
            return;
        }
        sb.git(&col, &["switch", "-q", "-c", "side"]);
        let added = [(UPPER, Some("theirs\n")), ("other.yml", Some("theirs\n"))];
        edit(&sb, &col, &added);
        sb.git(&col, &["switch", "-q", "main"]);
        sb.git(&col, bring);
        let before = kept(&sb, &col);
        respell(&col, UPPER, LOWER);
        for time in 1..=2 {
            let got = commit_all(&col, "m", &sb.options());
            assert_eq!(
                told(got),
                own_rename(UPPER, LOWER),
                "{bring:?}, time {time}"
            );
            assert_eq!(kept(&sb, &col), before, "{bring:?}, time {time}");
        }
        respell(&col, LOWER, "third.yml");
        assert!(commit_all(&col, "m", &sb.options()).unwrap().is_some());
        let want = ["a.txt", "opencollection.yml", "other.yml", "third.yml"];
        assert_eq!(in_commit(&sb, &col), want);
    }
}

// With this setting git goes on after a file it can't add, and writes the index.
#[test]
fn a_failing_add_still_takes_my_rename_out() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[(UPPER, Some("mine\n"))]);
    if !ignores_case(&col) {
        return;
    }
    sb.git(&col, &["config", "add.ignoreErrors", "true"]);
    write(&col, "shut.txt", "shut\n");
    #[cfg(unix)]
    let shut = crate::common::ModeGuard::set(col.join("shut.txt"), 0);
    #[cfg(windows)]
    let shut = {
        use std::os::windows::fs::OpenOptionsExt as _;
        let mut options = fs::OpenOptions::new();
        options
            .read(true)
            .share_mode(0)
            .open(col.join("shut.txt"))
            .unwrap()
    };
    let before = kept(&sb, &col);
    respell(&col, UPPER, LOWER);
    let said = told(commit_all(&col, "m", &sb.options()));
    assert!(said.contains("shut.txt"), "{said}");
    assert_eq!(kept(&sb, &col), before);
    drop(shut);
    fs::remove_file(col.join("shut.txt")).unwrap();
    let said = told(commit_all(&col, "m", &sb.options()));
    assert_eq!(said, own_rename(UPPER, LOWER));
    respell(&col, LOWER, "third.yml");
    assert!(commit_all(&col, "m", &sb.options()).unwrap().is_some());
    let want = ["a.txt", "opencollection.yml", "third.yml"];
    assert_eq!(in_commit(&sb, &col), want);
}

#[test]
fn the_text_about_a_stuck_index_names_a_way_out() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[(UPPER, Some("mine\n"))]);
    if !ignores_case(&col) {
        return;
    }
    let before = kept(&sb, &col);
    // Another program takes the lock as soon as `add` has let go of it.
    let hook = "#!/bin/sh\n: > .git/index.lock\n";
    #[cfg(unix)]
    sb.fake_tool("dest/col/.git/hooks", "post-index-change", hook);
    #[cfg(not(unix))]
    write(&col, ".git/hooks/post-index-change", hook);
    respell(&col, UPPER, LOWER);
    let said = told(commit_all(&col, "m", &sb.options()));
    let start = format!(
        "Nothing was committed: {UPPER} and {LOWER} are the same name on this computer's disk, \
         and git's index could not be corrected: "
    );
    let way_out = format!(
        ". Run git restore --staged -- \"{LOWER}\" in the repository's folder, then try again."
    );
    assert!(
        said.starts_with(&start) && said.ends_with(&way_out),
        "{said}"
    );
    fs::remove_file(col.join(".git/hooks/post-index-change")).unwrap();
    fs::remove_file(col.join(".git/index.lock")).unwrap();
    assert_ne!(kept(&sb, &col), before, "the new name is still staged");

    sb.git(&col, &["restore", "--staged", LOWER]);
    assert_eq!(kept(&sb, &col), before);
    let said = told(commit_all(&col, "m", &sb.options()));
    assert_eq!(said, own_rename(UPPER, LOWER));
    respell(&col, LOWER, "third.yml");
    assert!(commit_all(&col, "m", &sb.options()).unwrap().is_some());
    let want = ["a.txt", "opencollection.yml", "third.yml"];
    assert_eq!(in_commit(&sb, &col), want);
}

// Git leaves a file with this mark in the index although a folder is in its place.
#[test]
fn a_new_folder_in_place_of_a_file_is_taken_out() {
    for (file, folder) in [("a", "A"), ("\u{e9}", "\u{c9}")] {
        let sb = Sandbox::new();
        let col = base_with(&sb, &[(file, Some("mine\n"))]);
        if !ignores_case(&col) {
            return;
        }
        sb.git(&col, &["update-index", "--skip-worktree", file]);
        let before = kept(&sb, &col);
        fs::remove_file(col.join(file)).unwrap();
        write(&col, &format!("{folder}/x.yml"), "new\n");
        write(&col, &format!("{folder}/sub/y.yml"), "new\n");
        for time in 1..=2 {
            let got = commit_all(&col, "m", &sb.options());
            assert_eq!(told(got), own_rename(file, folder), "time {time}");
            assert_eq!(kept(&sb, &col), before, "time {time}");
        }
        fs::rename(col.join(folder), col.join("other")).unwrap();
        assert!(commit_all(&col, "m", &sb.options()).unwrap().is_some());
        let mut want = [
            "a.txt",
            "opencollection.yml",
            "other/sub/y.yml",
            "other/x.yml",
        ]
        .to_vec();
        want.push(file);
        want.sort_unstable();
        assert_eq!(in_commit(&sb, &col), want);
    }
}

fn rename_mine(name: &str, other: &str) -> String {
    format!(
        "{name} and {other} are the same file on this computer's disk. Nothing was changed. \
         Rename {name}, then try again."
    )
}

fn ask(name: &str, other: &str) -> String {
    format!(
        "{name} and {other} are the same file on this computer's disk. Nothing was changed. \
         Ask a teammate to rename one, then try again."
    )
}

pub(super) fn pulled(sb: &Sandbox, col: &Path) -> Result<RebasePulled, SyncError> {
    pull(sb, col, &sb.path().join("copies"))
}

type Go = fn(&Sandbox, &Path) -> Result<RebasePulled, SyncError>;

/// The pull is refused with `want`, and branch, files and index are as before.
fn refused(sb: &Sandbox, col: &Path, want: &str) {
    refused_by(pulled, sb, col, want);
}

pub(super) fn refused_by(go: Go, sb: &Sandbox, col: &Path, want: &str) {
    let before = (rev(sb, col, "HEAD"), snapshot(col));
    assert_eq!(told(go(sb, col)), want);
    assert_eq!((rev(sb, col, "HEAD"), snapshot(col)), before);
    assert!(
        clean(sb, col),
        "{}",
        sb.git(col, &["status", "--porcelain"])
    );
    assert!(!marked(sb, col), "no move was recorded");
    assert!(commit_all(col, "m", &sb.options()).unwrap().is_none());
}

/// My file, the one a teammate adds, and the names both are told by.
const PAIRS: [(&str, &str, &str, &str); 4] = [
    ("Foo.yml", "foo.yml", "Foo.yml", "foo.yml"),
    ("A/x.yml", "a", "A", "a"),
    ("a", "A/x.yml", "a", "A"),
    (UPPER, LOWER, UPPER, LOWER),
];

#[test]
fn a_fast_forward_that_brings_a_pair_changes_nothing() {
    for (mine, added, name, other) in PAIRS {
        let sb = Sandbox::new();
        let col = base_with(&sb, &[(mine, Some("mine\n"))]);
        if !ignores_case(&col) {
            return;
        }
        theirs(&sb, &[(added, Some("theirs\n"))]);
        refused(&sb, &col, &rename_mine(name, other));
    }
}

#[test]
fn a_replay_onto_a_pair_changes_nothing() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[]);
    if !ignores_case(&col) {
        return;
    }
    // My unpushed file makes the pair.
    edit(&sb, &col, &[("foo.yml", Some("mine\n"))]);
    theirs(&sb, &[("Foo.yml", Some("theirs\n"))]);
    refused(&sb, &col, &rename_mine("foo.yml", "Foo.yml"));

    // Both are theirs, so there is nothing to rename here.
    let sb = Sandbox::new();
    let col = base_with(&sb, &[]);
    edit(&sb, &col, &[("c.txt", Some("mine\n"))]);
    let pair = [("Foo.yml", Some("one\n")), ("foo.yml", Some("two\n"))];
    theirs(&sb, &pair);
    refused(&sb, &col, &ask("Foo.yml", "foo.yml"));
}

#[test]
fn a_stale_ignorecase_setting_does_not_matter_to_a_pull() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[("Foo.yml", Some("mine\n"))]);
    if !ignores_case(&col) {
        return;
    }
    sb.git(&col, &["config", "core.ignorecase", "false"]);
    theirs(&sb, &[("foo.yml", Some("theirs\n"))]);
    refused(&sb, &col, &rename_mine("Foo.yml", "foo.yml"));
}

#[test]
fn renaming_my_file_lets_the_pull_through() {
    for ((mine, added, name, other), (from, to, now)) in PAIRS.into_iter().zip([
        ("Foo.yml", "Mine.yml", "Mine.yml"),
        ("A", "B", "B/x.yml"),
        ("a", "b", "b"),
        (UPPER, "Mine.yml", "Mine.yml"),
    ]) {
        let sb = Sandbox::new();
        let col = base_with(&sb, &[(mine, Some("mine\n"))]);
        if !ignores_case(&col) {
            return;
        }
        theirs(&sb, &[(added, Some("theirs\n"))]);
        assert_eq!(told(pulled(&sb, &col)), rename_mine(name, other));
        fs::rename(col.join(from), col.join(to)).unwrap();
        assert!(commit_all(&col, "m", &sb.options()).unwrap().is_some());
        let got = pulled(&sb, &col).unwrap();
        assert!(
            matches!(got, RebasePulled::Rebased { unpushed: 1, .. }),
            "{mine}: {got:?}"
        );
        assert_eq!(text(&col, now), "mine\n", "{mine}");
        assert_eq!(text(&col, added), "theirs\n", "{mine}");
        assert!(clean(&sb, &col), "{mine}");
        assert!(commit_all(&col, "m", &sb.options()).unwrap().is_none());
    }
}

#[test]
fn sync_names_the_pair_and_goes_on_after_a_rename_and_retry() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[("Foo.yml", Some("mine\n"))]);
    if !ignores_case(&col) {
        return;
    }
    theirs(&sb, &[("foo.yml", Some("theirs\n"))]);
    let sync = start(&sb, &col, Role::Write);
    wait_for(&sync, Some(&rename_mine("Foo.yml", "foo.yml")));
    fs::rename(col.join("Foo.yml"), col.join("Mine.yml")).unwrap();
    sync.retry();
    wait_for(&sync, None);
    let origin = sb.path().join("origin.git");
    let sent = |name: &str| sb.git(&origin, &["show", &format!("main:{name}")]);
    assert_eq!(sent("Mine.yml"), "mine\n");
    assert_eq!(sent("foo.yml"), "theirs\n");
}

#[test]
fn a_reader_is_told_to_ask() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[("Foo.yml", Some("mine\n"))]);
    if !ignores_case(&col) {
        return;
    }
    let local = rev(&sb, &col, "HEAD");
    theirs(&sb, &[("foo.yml", Some("theirs\n"))]);
    let sync = start(&sb, &col, Role::Read);
    wait_for(&sync, Some(&ask("Foo.yml", "foo.yml")));
    assert_eq!(rev(&sb, &col, "HEAD"), local);
    assert_eq!(text(&col, "Foo.yml"), "mine\n");
}

#[test]
fn a_case_only_rename_still_pulls() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[("Foo.yml", Some("text\n"))]);
    let tip = theirs(&sb, &[("Foo.yml", None), ("foo.yml", Some("text\n"))]);
    let got = pulled(&sb, &col).unwrap();
    assert_eq!(got, RebasePulled::FastForwarded { to: tip });
    assert_eq!(text(&col, "foo.yml"), "text\n");
    assert!(clean(&sb, &col));
    assert!(commit_all(&col, "m", &sb.options()).unwrap().is_none());
}

#[test]
fn a_disk_that_keeps_both_names_takes_both() {
    // Git's setting may still say that case is ignored; the disk decides.
    for setting in ["true", "false"] {
        for (mine, added, ..) in PAIRS {
            let sb = Sandbox::new();
            let col = base_with(&sb, &[(mine, Some("mine\n"))]);
            if ignores_case(&col) {
                return;
            }
            sb.git(&col, &["config", "core.ignorecase", setting]);
            let tip = theirs(&sb, &[(added, Some("theirs\n"))]);
            let got = pulled(&sb, &col).unwrap();
            assert_eq!(got, RebasePulled::FastForwarded { to: tip });
            assert_eq!(text(&col, mine), "mine\n");
            assert_eq!(text(&col, added), "theirs\n");
            assert!(commit_all(&col, "m", &sb.options()).unwrap().is_none());
        }
    }
}

#[test]
fn the_team_sees_the_whole_text_of_a_refused_pull() {
    let error = |here| SyncError::Twins {
        name: "Foo.yml".into(),
        other: "foo.yml".into(),
        here,
    };
    let message = rename_mine("Foo.yml", "foo.yml");
    assert_eq!(classify(&error(true)), SyncFailure::Other { message });
    let message = ask("Foo.yml", "foo.yml");
    assert_eq!(classify(&error(false)), SyncFailure::Other { message });
}

pub(super) fn squashed(sb: &Sandbox, col: &Path) -> Result<RebasePulled, SyncError> {
    let copies = sb.path().join("copies");
    squash_unpushed(col, "m", &copies, &CancelFlag::new(), &sb.options())
}

/// Two unpushed commits that cancel out.
pub(super) fn there_and_back(sb: &Sandbox, col: &Path) {
    edit(sb, col, &[("c.txt", Some("c\n"))]);
    edit(sb, col, &[("c.txt", None)]);
}

#[test]
fn a_squash_that_only_moves_forward_brings_no_pair() {
    for unpushed in [false, true] {
        let sb = Sandbox::new();
        let col = base_with(&sb, &[("Foo.yml", Some("mine\n"))]);
        if !ignores_case(&col) {
            return;
        }
        if unpushed {
            there_and_back(&sb, &col);
        }
        theirs(&sb, &[("foo.yml", Some("theirs\n"))]);
        refused_by(squashed, &sb, &col, &rename_mine("Foo.yml", "foo.yml"));
        assert_eq!(text(&col, "Foo.yml"), "mine\n", "unpushed: {unpushed}");
    }
}

#[test]
fn a_squash_without_a_pair_still_moves_forward() {
    for unpushed in [false, true] {
        let sb = Sandbox::new();
        let col = base_with(&sb, &[("Foo.yml", Some("mine\n"))]);
        if unpushed {
            there_and_back(&sb, &col);
        }
        let tip = theirs(&sb, &[("x.txt", Some("theirs\n"))]);
        let got = squashed(&sb, &col).unwrap();
        assert_eq!(got, RebasePulled::FastForwarded { to: tip.clone() });
        assert_eq!(rev(&sb, &col, "HEAD"), tip, "unpushed: {unpushed}");
        assert_eq!(text(&col, "x.txt"), "theirs\n");
        assert!(clean(&sb, &col));
    }
}

#[test]
fn a_pull_that_checks_signatures_brings_no_pair() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[("Foo.yml", Some("mine\n"))]);
    if !ignores_case(&col) {
        return;
    }
    sb.git(&col, &["config", "merge.verifySignatures", "true"]);
    theirs(&sb, &[("foo.yml", Some("theirs\n"))]);
    refused(&sb, &col, &rename_mine("Foo.yml", "foo.yml"));
}

/// A clone where both sides changed `b.txt` and I deleted `gone.txt`, which they changed, so the
/// pull conflicts. `mine` and `added` are new on either side. `None` where the disk minds case.
fn conflicting(
    sb: &Sandbox,
    mine: &[(&str, Option<&str>)],
    added: &[(&str, Option<&str>)],
) -> Option<PathBuf> {
    let base = [("b.txt", Some("base\n")), ("gone.txt", Some("base\n"))];
    let col = base_with(sb, &base);
    if !ignores_case(&col) {
        return None;
    }
    let edits = [("b.txt", Some("mine\n")), ("gone.txt", None)];
    edit(sb, &col, &[&edits[..], mine].concat());
    let edits = [("b.txt", Some("theirs\n")), ("gone.txt", Some("theirs\n"))];
    theirs(sb, &[&edits[..], added].concat());
    Some(col)
}

#[test]
fn a_conflict_beside_a_pair_changes_nothing() {
    let both = [("Foo.yml", Some("one\n")), ("foo.yml", Some("two\n"))];
    for (mine, added, want) in [
        (&[][..], &both[..], ask("Foo.yml", "foo.yml")),
        (&both[1..], &both[..1], rename_mine("foo.yml", "Foo.yml")),
    ] {
        let sb = Sandbox::new();
        let Some(col) = conflicting(&sb, mine, added) else {
            return;
        };
        refused(&sb, &col, &want);
        for left in ["copies", "copies.deleted"] {
            assert!(!sb.path().join(left).exists(), "{left}");
        }
    }
}

#[test]
fn a_conflict_after_i_rename_my_file_goes_through() {
    let sb = Sandbox::new();
    let mine = [("foo.yml", Some("mine\n"))];
    let added = [("Foo.yml", Some("theirs\n"))];
    let Some(col) = conflicting(&sb, &mine, &added) else {
        return;
    };
    assert_eq!(told(pulled(&sb, &col)), rename_mine("foo.yml", "Foo.yml"));
    fs::rename(col.join("foo.yml"), col.join("Mine.yml")).unwrap();
    assert!(commit_all(&col, "m", &sb.options()).unwrap().is_some());
    let RebasePulled::Conflicted { paths, .. } = pulled(&sb, &col).unwrap() else {
        panic!("expected a conflict");
    };
    assert_eq!(
        kinds(&paths),
        [
            ("b.txt", ConflictKind::BothChanged),
            ("gone.txt", ConflictKind::DeletedLocally)
        ]
    );
    assert_eq!(text(&col, "Mine.yml"), "mine\n");
    assert_eq!(text(&col, "Foo.yml"), "theirs\n");
    assert!(clean(&sb, &col));
    assert!(commit_all(&col, "m", &sb.options()).unwrap().is_none());
}

/// The conflict in `paths` is on `b.txt` alone.
fn on_b(got: Result<RebasePulled, SyncError>, row: &str) {
    let Ok(RebasePulled::Conflicted { paths, .. }) = &got else {
        panic!("{row}: expected a conflict, got {got:?}");
    };
    let want = [("b.txt", ConflictKind::BothChanged)];
    assert_eq!(kinds(paths), want, "{row}");
}

/// The remote holds `Foo.yml` and `foo.yml`, `col` has the first as `own`, and `b.txt`
/// conflicts. The pull ends with both texts here, and a push takes nothing but my rename along.
fn parted_goes_through(sb: &Sandbox, col: &Path, own: &str, team: &str) {
    on_b(pulled(sb, col), own);
    assert!(clean(sb, col) && !marked(sb, col));
    assert!(commit_all(col, "m", &sb.options()).unwrap().is_none());
    for (name, want) in [(own, "one\n"), ("foo.yml", team), ("b.txt", "theirs\n")] {
        assert_eq!(text(col, name), want, "{name}");
        assert_eq!(sb.git(col, &["show", &format!("HEAD:{name}")]), want);
    }
    let sent = [
        "diff",
        "--name-status",
        "--no-renames",
        "origin/main",
        "HEAD",
    ];
    let sent = sb.git(col, &sent);
    let mut sent: Vec<&str> = sent.lines().collect();
    sent.sort_unstable();
    assert_eq!(sent, [format!("A\t{own}").as_str(), "D\tFoo.yml"]);
}

// Only the result reaches the disk, so the remote may hold a pair that my rename parts.
#[test]
fn a_conflict_after_i_rename_what_the_remote_still_holds_goes_through() {
    for team in ["one\n", "two\n"] {
        let sb = Sandbox::new();
        let base = [("b.txt", Some("base\n")), ("Foo.yml", Some("one\n"))];
        let col = base_with(&sb, &base);
        if !ignores_case(&col) {
            return;
        }
        edit(&sb, &col, &[("b.txt", Some("mine\n"))]);
        theirs(&sb, &[("b.txt", Some("theirs\n")), ("foo.yml", Some(team))]);
        fs::rename(col.join("Foo.yml"), col.join("Mine.yml")).unwrap();
        assert!(commit_all(&col, "m", &sb.options()).unwrap().is_some());
        parted_goes_through(&sb, &col, "Mine.yml", team);
    }
}

#[test]
fn a_conflict_after_the_guides_steps_goes_through() {
    let sb = Sandbox::new();
    base_with(&sb, &[("b.txt", Some("base\n"))]);
    let pair = [("Foo.yml", Some("one\n")), ("foo.yml", Some("two\n"))];
    theirs(&sb, &pair);
    let col = fresh(&sb);
    if !ignores_case(&col) {
        return;
    }
    part(&sb, &col, "Foo.yml", "Foo-2.yml", "foo.yml");
    sb.git(&col, &["commit", "-q", "-m", "Rename one"]);
    edit(&sb, &col, &[("b.txt", Some("mine\n"))]);
    theirs(&sb, &[("b.txt", Some("theirs\n"))]);
    parted_goes_through(&sb, &col, "Foo-2.yml", "two\n");
}

/// A clone where I renamed `from` to `to` and both sides changed `b.txt`.
fn renamed_beside_a_conflict(sb: &Sandbox, from: &str, to: &str) -> PathBuf {
    let base = [("b.txt", Some("base\n")), (from, Some("text\n"))];
    let col = base_with(sb, &base);
    edit(sb, &col, &[("b.txt", Some("mine\n"))]);
    // Through a third name, so that git sees the new spelling.
    for (old, new) in [(from, "between"), ("between", to)] {
        fs::remove_file(col.join(old)).unwrap();
        if let Some((folder, _)) = old.split_once('/') {
            fs::remove_dir(col.join(folder)).unwrap();
        }
        edit(sb, &col, &[(new, Some("text\n"))]);
    }
    theirs(sb, &[("b.txt", Some("theirs\n"))]);
    col
}

// Removed after the new name is written, the old one would take the only file with it.
#[test]
fn a_conflict_after_i_respell_a_file_keeps_it() {
    let mut wrong = Vec::new();
    for (from, to) in [
        ("Foo.yml", "foo.yml"),
        (UPPER, LOWER),
        ("A/x.yml", "a/x.yml"),
        ("a", "A/x.yml"),
        ("A/x.yml", "a"),
        ("c", "c/x.yml"),
        ("c/x.yml", "c"),
    ] {
        let sb = Sandbox::new();
        let col = renamed_beside_a_conflict(&sb, from, to);

        let pull = match pulled(&sb, &col) {
            Ok(RebasePulled::Conflicted { paths, .. }) => format!("{:?}", kinds(&paths)),
            other => format!("{other:?}"),
        };
        let names = in_commit(&sb, &col);
        let has = |name: &str| names.iter().any(|n| n == name);
        let head = (has(to), has(from));
        let disk = fs::read_to_string(col.join(to)).ok();
        let status = sb.git(&col, &["status", "--porcelain"]);
        let next = commit_all(&col, "m", &sb.options()).map(|made| made.is_none());
        let got = (pull, head, disk, status, next.map_err(|e| e.to_string()));
        let want = (
            format!("{:?}", [("b.txt", ConflictKind::BothChanged)]),
            (true, false),
            Some("text\n".to_owned()),
            String::new(),
            Ok(true),
        );
        if got != want {
            wrong.push((from, to, got));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn a_conflict_with_their_case_rename_is_no_pair() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[("Foo.yml", Some("base\n"))]);
    edit(&sb, &col, &[("Foo.yml", Some("mine\n"))]);
    let tip = theirs(&sb, &[("Foo.yml", None), ("foo.yml", Some("theirs\n"))]);
    let RebasePulled::Conflicted { to, paths } = pulled(&sb, &col).unwrap() else {
        panic!("expected a conflict");
    };
    assert_eq!(to, tip);
    assert_eq!(kinds(&paths), [("Foo.yml", ConflictKind::DeletedRemotely)]);
    assert_eq!(text(&col, "foo.yml"), "theirs\n");
    let copy = sb.path().join("copies").join("Foo.yml");
    assert_eq!(fs::read_to_string(copy).unwrap(), "mine\n");
    assert!(clean(&sb, &col));
}

/// Nothing of the conflict was kept outside the repository.
#[cfg(unix)]
fn no_copies(sb: &Sandbox) -> bool {
    let left = ["copies", "copies.deleted"];
    left.iter().all(|left| !sb.path().join(left).exists())
}

/// A pull that meets git's lock, from the start or from the first step that writes files, sends
/// no deletion while the lock is held or after, and ends whole once it is gone.
#[cfg(unix)]
fn a_held_lock_loses_no_rename(from_the_start: bool) {
    for (from, to) in [
        ("Foo.yml", "Mine.yml"),
        ("Foo.yml", "foo.yml"),
        (UPPER, LOWER),
        ("a", "A/x.yml"),
        ("A/x.yml", "a"),
    ] {
        let row = format!("{from} to {to}");
        let sb = Sandbox::new();
        let col = renamed_beside_a_conflict(&sb, from, to);
        let before = (rev(&sb, &col, "HEAD"), snapshot(&col));
        let lock = col.join(".git/index.lock");
        let opts = if from_the_start {
            fs::write(&lock, "").unwrap();
            sb.options()
        } else {
            let take = format!(": > '{}'", lock.display());
            crate::git_sync::wrapped(&sb, "locking", "checkout \"*|*\" --keep", &take, "").0
        };
        let copies = sb.path().join("copies");
        let got = rebase_pull(&col, &copies, &CancelFlag::new(), &opts);
        assert!(got.is_err(), "{row}: {got:?}");
        assert!(lock.exists(), "{row}");
        let held = commit_all(&col, "m", &sb.options());
        assert!(!matches!(held, Ok(Some(_))), "{row}: {held:?}");
        assert_eq!(rev(&sb, &col, "HEAD"), before.0, "{row}");
        fs::remove_file(&lock).unwrap();
        let free = commit_all(&col, "m", &sb.options());
        assert!(matches!(free, Ok(None)), "{row}: {free:?}");
        assert_eq!((rev(&sb, &col, "HEAD"), snapshot(&col)), before, "{row}");
        assert!(!marked(&sb, &col) && no_copies(&sb), "{row}");

        on_b(pulled(&sb, &col), &row);
        assert_eq!(in_commit(&sb, &col).len(), 4, "{row}");
        assert_eq!(sb.git(&col, &["show", &format!("HEAD:{to}")]), "text\n");
        assert_eq!(
            (text(&col, to), text(&col, "b.txt")),
            ("text\n".into(), "theirs\n".into())
        );
        assert_eq!(fs::read_to_string(copies.join("b.txt")).unwrap(), "mine\n");
        assert!(clean(&sb, &col), "{row}");
    }
}

#[cfg(unix)]
#[test]
fn a_lock_that_appears_during_the_move_loses_no_rename() {
    a_held_lock_loses_no_rename(false);
}

#[cfg(unix)]
#[test]
fn a_lock_that_is_there_from_the_start_loses_no_rename() {
    a_held_lock_loses_no_rename(true);
}

// As arguments these names would pass the length that Windows allows for one command.
#[cfg(unix)]
#[test]
fn a_big_renamed_folder_beside_a_conflict_goes_through() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[("b.txt", Some("base\n"))]);
    for number in 0..1500 {
        write(
            &col,
            &format!("Users/Get the thing number {number}.yml"),
            "x\n",
        );
    }
    sb.commit_all(&col, "many");
    sb.git(&col, &["push", "-q", "origin", "HEAD:main"]);
    fs::rename(col.join("Users"), col.join("Users and permissions")).unwrap();
    edit(&sb, &col, &[("b.txt", Some("mine\n"))]);
    theirs(&sb, &[("b.txt", Some("theirs\n"))]);
    let (opts, log) = crate::git_sync::wrapped(&sb, "logging", "none", ":", "");
    let copies = sb.path().join("copies");
    on_b(
        rebase_pull(&col, &copies, &CancelFlag::new(), &opts),
        "1500 files",
    );
    let names = in_commit(&sb, &col);
    let moved = names
        .iter()
        .filter(|n| n.starts_with("Users and permissions/"));
    assert_eq!((names.len(), moved.count()), (1503, 1500));
    assert!(clean(&sb, &col));
    let calls = fs::read_to_string(log).unwrap();
    assert!(!calls.contains("Get the thing"), "a path was an argument");
}

#[test]
fn a_failed_move_leaves_older_copies_and_marks_alone() {
    let sb = Sandbox::new();
    let names = ["b.txt", "deep/n.txt", "gone.txt", "m.txt"];
    let col = base_with(&sb, &names.map(|name| (name, Some("base\n"))));
    let mine = |name| (name, (name != "gone.txt").then_some("mine\n"));
    edit(&sb, &col, &names.map(mine));
    theirs(&sb, &names.map(|name| (name, Some("theirs\n"))));
    let [copies, marks] = ["copies", "copies.deleted"].map(|dir| sb.path().join(dir));
    write(&copies, "b.txt", "older\n");
    write(&copies, "other.txt", "older\n");
    write(&marks, "m.txt", "");
    let before = (snapshot(&copies), snapshot(&marks));
    let lock = col.join(".git/index.lock");
    fs::write(&lock, "").unwrap();
    let got = pulled(&sb, &col);
    assert!(matches!(got, Err(SyncError::Busy { .. })), "{got:?}");
    let bytes = |all: BTreeMap<PathBuf, String>| -> Vec<_> {
        let bare = |text: String| text.split_once(' ').map(|(_, t)| t.to_owned());
        all.into_iter()
            .map(|(path, text)| (path, bare(text)))
            .collect()
    };
    let after = (snapshot(&copies), snapshot(&marks));
    assert_eq!(
        (bytes(after.0), bytes(after.1)),
        (bytes(before.0), bytes(before.1))
    );

    fs::remove_file(&lock).unwrap();
    assert!(matches!(
        pulled(&sb, &col),
        Ok(RebasePulled::Conflicted { .. })
    ));
    for (name, want) in [
        ("b.txt", "mine\n"),
        ("deep/n.txt", "mine\n"),
        ("m.txt", "mine\n"),
        ("other.txt", "older\n"),
    ] {
        assert_eq!(text(&copies, name), want, "{name}");
    }
    assert!(marks.join("gone.txt").exists() && !marks.join("m.txt").exists());
}

// Git takes the new name for a file of the user's where it folds only plain letters.
#[test]
fn their_accented_case_rename_beside_a_conflict_is_whole_or_nothing() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[("b.txt", Some("base\n")), (UPPER, Some("text\n"))]);
    edit(&sb, &col, &[("b.txt", Some("mine\n"))]);
    let renamed = [
        (UPPER, None),
        (LOWER, Some("text\n")),
        ("b.txt", Some("theirs\n")),
    ];
    theirs(&sb, &renamed);
    if ignores_case(&col) {
        let before = (rev(&sb, &col, "HEAD"), snapshot(&col));
        let said = told(pulled(&sb, &col));
        assert!(said.contains(LOWER), "{said}");
        assert_eq!((rev(&sb, &col, "HEAD"), snapshot(&col)), before);
        assert!(clean(&sb, &col) && !marked(&sb, &col));
        for left in ["copies", "copies.deleted"] {
            assert!(!sb.path().join(left).exists(), "{left}");
        }
        assert!(commit_all(&col, "m", &sb.options()).unwrap().is_none());
    } else {
        on_b(pulled(&sb, &col), LOWER);
        assert_eq!(text(&col, LOWER), "text\n");
    }
}

/// Commits in `col` are signed by a program that runs `lines`.
#[cfg(unix)]
pub(super) fn signs_with(sb: &Sandbox, col: &Path, lines: &str) {
    let body = format!("#!/bin/sh\ncat > /dev/null\n{lines}");
    let gpg = sb.fake_tool("signer", "gpg", &body).join("gpg");
    sb.git(col, &["config", "gpg.program", gpg.to_str().unwrap()]);
    sb.git(col, &["config", "commit.gpgSign", "true"]);
}

/// No folder of a move or of an index of its own is left in the git dir.
fn no_folders(col: &Path) -> bool {
    let entries = fs::read_dir(col.join(".git")).unwrap();
    let mut names = entries.map(|entry| entry.unwrap().file_name());
    !names.any(|name| name.to_string_lossy().starts_with("apinata-move-"))
}

// The commit is made without `git commit`, which would follow this setting by itself.
#[cfg(unix)]
#[test]
fn the_commit_after_a_conflict_is_signed_and_keeps_a_new_mode() {
    use std::os::unix::fs::PermissionsExt as _;
    let sb = Sandbox::new();
    let col = base_with(&sb, &[("b.txt", Some("base\n")), ("run.sh", Some("x\n"))]);
    edit(&sb, &col, &[("b.txt", Some("mine\n"))]);
    fs::set_permissions(col.join("run.sh"), fs::Permissions::from_mode(0o755)).unwrap();
    sb.commit_all(&col, "mode");
    theirs(&sb, &[("b.txt", Some("theirs\n"))]);
    signs_with(
        &sb,
        &col,
        "printf '\\n[GNUPG:] SIG_CREATED x\\n' >&2\n\
         printf '%s\\n' '-----BEGIN PGP SIGNATURE-----' '' x '-----END PGP SIGNATURE-----'\n",
    );
    on_b(pulled(&sb, &col), "signed");
    let made = sb.git(&col, &["cat-file", "commit", "HEAD"]);
    assert!(made.contains("\ngpgsig "), "{made}");
    assert!(
        made.contains("Keep local changes after a sync conflict"),
        "{made}"
    );
    let listed = sb.git(&col, &["ls-files", "-s", "run.sh"]);
    assert!(listed.starts_with("100755 "), "{listed}");
    assert!(clean(&sb, &col) && no_folders(&col));
}

#[cfg(unix)]
#[test]
fn a_commit_that_cannot_be_signed_changes_nothing() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[("b.txt", Some("base\n"))]);
    edit(&sb, &col, &[("b.txt", Some("mine\n"))]);
    edit(&sb, &col, &[("c.txt", Some("mine\n"))]);
    theirs(&sb, &[("b.txt", Some("theirs\n"))]);
    signs_with(&sb, &col, "echo 'no such key' >&2; exit 2\n");
    let before = (rev(&sb, &col, "HEAD"), snapshot(&col));
    let said = told(pulled(&sb, &col));
    assert!(said.contains("no such key"), "{said}");
    assert_eq!((rev(&sb, &col, "HEAD"), snapshot(&col)), before);
    assert!(clean(&sb, &col) && !marked(&sb, &col));
    assert!(no_copies(&sb) && no_folders(&col));
}

#[cfg(unix)]
#[test]
fn links_and_submodules_of_mine_are_in_the_commit_after_a_conflict() {
    let sb = Sandbox::new();
    let col = base_with(
        &sb,
        &[("b.txt", Some("base\n")), ("link", Some("a file\n"))],
    );
    edit(&sb, &col, &[("b.txt", Some("mine\n"))]);
    fs::remove_file(col.join("link")).unwrap();
    std::os::unix::fs::symlink("b.txt", col.join("link")).unwrap();
    sb.git(&col, &["init", "-q", "-b", "main", "sub"]);
    let inner = edit(&sb, &col.join("sub"), &[("in.txt", Some("in\n"))]);
    sb.commit_all(&col, "link and submodule");
    theirs(&sb, &[("b.txt", Some("theirs\n"))]);
    let want = sb.git(&col, &["ls-tree", "HEAD", "link", "sub"]);
    assert!(want.contains("120000 ") && want.contains(&format!("160000 commit {inner}")));
    on_b(pulled(&sb, &col), "link and submodule");
    assert_eq!(sb.git(&col, &["ls-tree", "HEAD", "link", "sub"]), want);
    assert_eq!(fs::read_link(col.join("link")).unwrap(), Path::new("b.txt"));
    assert_eq!(text(&col, "sub/in.txt"), "in\n");
    assert!(clean(&sb, &col));
}

#[cfg(unix)]
#[test]
fn a_file_on_disk_never_gets_into_the_commit_after_a_conflict() {
    let sb = Sandbox::new();
    let base = [("b.txt", Some("base\n")), (".gitignore", Some(".env\n"))];
    let col = base_with(&sb, &base);
    edit(
        &sb,
        &col,
        &[("b.txt", Some("mine\n")), ("c.txt", Some("mine\n"))],
    );
    write(&col, ".env", "KEY=1\n");
    theirs(&sb, &[("b.txt", Some("theirs\n"))]);
    // First while the commit is made, then right before git moves the files.
    let save = format!("echo late > '{}'", col.join("late.txt").display());
    let opts = crate::git_sync::wrapped(&sb, "saving", "commit-tree", &save, "").0;
    let copies = sb.path().join("copies");
    let got = rebase_pull(&col, &copies, &CancelFlag::new(), &opts);
    assert!(matches!(got, Err(SyncError::Dirty)), "{got:?}");
    assert!(no_copies(&sb));
    fs::remove_file(col.join("late.txt")).unwrap();
    let opts = crate::git_sync::wrapped(&sb, "later", "--keep", &save, "").0;
    let got = rebase_pull(&col, &copies, &CancelFlag::new(), &opts);
    on_b(got, "saved during the move");
    let want = [
        ".gitignore",
        "a.txt",
        "b.txt",
        "c.txt",
        "opencollection.yml",
    ];
    assert_eq!(in_commit(&sb, &col), want);
    assert_eq!(text(&col, "late.txt"), "late\n");
    assert_eq!(text(&col, ".env"), "KEY=1\n");
}

#[cfg(unix)]
#[test]
fn a_copy_that_was_changed_meanwhile_is_not_taken_back() {
    let sb = Sandbox::new();
    let names = ["b.txt", "deep/n.txt", "gone.txt", "m.txt"];
    let col = base_with(&sb, &names.map(|name| (name, Some("base\n"))));
    let mine = |name| (name, (name != "gone.txt").then_some("mine\n"));
    edit(&sb, &col, &names.map(mine));
    theirs(&sb, &names.map(|name| (name, Some("theirs\n"))));
    let [copies, marks] = ["copies", "copies.deleted"].map(|dir| sb.path().join(dir));
    write(&copies, "b.txt", "older\n");
    write(&marks, "m.txt", "");
    let lines = format!(
        "echo edited > '{0}/b.txt'; echo edited > '{0}/deep/n.txt'; echo edited > '{1}/m.txt'; \
         : > '{2}/.git/index.lock'",
        copies.display(),
        marks.display(),
        col.display()
    );
    let opts = crate::git_sync::wrapped(&sb, "editing", "--keep", &lines, "").0;
    let got = rebase_pull(&col, &copies, &CancelFlag::new(), &opts);
    assert!(matches!(got, Err(SyncError::Busy { .. })), "{got:?}");
    for (dir, name) in [
        (&copies, "b.txt"),
        (&copies, "deep/n.txt"),
        (&marks, "m.txt"),
    ] {
        assert_eq!(text(dir, name), "edited\n", "{name}");
    }
    assert!(!copies.join("m.txt").exists() && !marks.join("gone.txt").exists());
}

// Shown as text, both names are the same.
#[cfg(target_os = "linux")]
#[test]
fn names_that_are_not_utf8_are_kept_and_committed() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt as _;
    let sb = Sandbox::new();
    base_with(&sb, &[]);
    let (both, alone) = (
        OsStr::from_bytes(b"n\xff.yml"),
        OsStr::from_bytes(b"n\xfe.yml"),
    );
    // The first is quoted as git reads it.
    let team = |text| theirs(&sb, &[("\"n\\377.yml\"", Some(text))]);
    team("base\n");
    let col = fresh(&sb);
    fs::write(col.join(both), "mine\n").unwrap();
    fs::write(col.join(alone), "alone\n").unwrap();
    sb.commit_all(&col, "mine");
    team("theirs\n");
    let Ok(RebasePulled::Conflicted { paths, .. }) = pulled(&sb, &col) else {
        panic!("expected a conflict");
    };
    assert_eq!(
        kinds(&paths),
        [("n\u{fffd}.yml", ConflictKind::BothChanged)]
    );
    let read = |at: PathBuf| fs::read_to_string(at).unwrap();
    assert_eq!(read(sb.path().join("copies").join(both)), "mine\n");
    assert_eq!(read(col.join(both)), "theirs\n");
    assert_eq!(read(col.join(alone)), "alone\n");
    assert!(clean(&sb, &col));
    let sent = sb.git(&col, &["diff", "--name-status", "origin/main", "HEAD"]);
    assert_eq!(sent, "A\t\"n\\376.yml\"\n");
}

/// Set in the process that is killed: the clone it pulls into.
#[cfg(unix)]
const KILLED: &str = "APINATA_TEST_KILLED_PULL";

#[cfg(unix)]
#[test]
fn a_pull_killed_after_its_first_copies_loses_no_work() {
    use std::os::unix::process::ExitStatusExt as _;
    if let Some(col) = std::env::var_os(KILLED) {
        let col = PathBuf::from(col);
        let copies = col.join("../../copies");
        let opts = apinata_core::GitOptions::new();
        let got = rebase_pull(&col, &copies, &CancelFlag::new(), &opts);
        panic!("the pull was not killed: {got:?}");
    }
    let sb = Sandbox::new();
    let col = renamed_beside_a_conflict(&sb, "Foo.yml", "Mine.yml");
    let index = || fs::read(col.join(".git/index")).unwrap();
    let before = (rev(&sb, &col, "HEAD"), snapshot(&col), index());
    // Git refreshes the index after the copies and right before the move.
    let kill = "kill -9 $PPID; exit 1";
    let (_, log) = crate::git_sync::wrapped(&sb, "killing", "update-index -q", kill, "");
    let child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "team_rebase::case_pairs::a_pull_killed_after_its_first_copies_loses_no_work",
        ])
        .envs(sb.env())
        .env("PATH", crate::git_support::path_with(log.parent().unwrap()))
        .env(KILLED, &col)
        .output()
        .unwrap();
    let said = [child.stdout, child.stderr].concat();
    let said = String::from_utf8_lossy(&said);
    assert_eq!(child.status.signal(), Some(9), "{said}");
    let copy = sb.path().join("copies/b.txt");
    assert_eq!(fs::read_to_string(&copy).unwrap(), "mine\n");
    assert_eq!((rev(&sb, &col, "HEAD"), snapshot(&col), index()), before);
    assert!(!marked(&sb, &col));
    assert!(commit_all(&col, "m", &sb.options()).unwrap().is_none());
    on_b(pulled(&sb, &col), "after the kill");
    assert_eq!(text(&col, "Mine.yml"), "text\n");
    assert_eq!(fs::read_to_string(&copy).unwrap(), "mine\n");
    assert!(clean(&sb, &col) && no_folders(&col));
}

// Another window may have finished the same pull, and then its report points at this copy.
#[cfg(unix)]
#[test]
fn a_pull_that_lost_to_another_window_keeps_its_copy() {
    let sb = Sandbox::new();
    let col = base_with(&sb, &[("b.txt", Some("base\n"))]);
    edit(&sb, &col, &[("b.txt", Some("mine\n"))]);
    theirs(&sb, &[("b.txt", Some("theirs\n"))]);
    let git = crate::git_support::real_git();
    let other = format!("'{}' commit -q --allow-empty -m other", git.display());
    let opts = crate::git_sync::wrapped(&sb, "other", "update-index -q", &other, "").0;
    let copies = sb.path().join("copies");
    let got = rebase_pull(&col, &copies, &CancelFlag::new(), &opts);
    assert!(matches!(got, Err(SyncError::Failed { .. })), "{got:?}");
    assert_eq!(text(&copies, "b.txt"), "mine\n");
    assert_eq!(text(&col, "b.txt"), "mine\n");
    assert!(clean(&sb, &col) && !marked(&sb, &col));
}

#[cfg(unix)]
#[test]
fn a_held_move_lock_stops_before_any_copy() {
    use std::os::unix::fs::MetadataExt as _;
    let sb = Sandbox::new();
    let names = ["b.txt", "n.txt"];
    let col = base_with(&sb, &names.map(|name| (name, Some("base\n"))));
    edit(&sb, &col, &names.map(|name| (name, Some("mine\n"))));
    theirs(&sb, &names.map(|name| (name, Some("theirs\n"))));
    let copies = sb.path().join("copies");
    write(&copies, "b.txt", "older\n");
    // A copy that was written and put back has another file number.
    let file = || fs::metadata(copies.join("b.txt")).unwrap().ino();
    let state = || {
        (
            rev(&sb, &col, "HEAD"),
            snapshot(&col),
            snapshot(&copies),
            file(),
        )
    };
    let before = state();
    let lock = fs::File::create(col.join(".git/apinata-move.lock")).unwrap();
    lock.try_lock().unwrap();
    let said = told(pulled(&sb, &col));
    assert!(said.contains("Another Apinata window"), "{said}");
    assert_eq!(state(), before);
    assert!(!marked(&sb, &col) && !sb.path().join("copies.deleted").exists());
    lock.unlock().unwrap();
    assert!(matches!(
        pulled(&sb, &col),
        Ok(RebasePulled::Conflicted { .. })
    ));
    assert_eq!(text(&copies, "b.txt"), "mine\n");
}
