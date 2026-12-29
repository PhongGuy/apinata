//! Two names in the repository that are one file on a disk that ignores case: sync stops and
//! names both, and nothing is changed or deleted for the team.

use super::half_done::{marked, snapshot, text};
use super::*;
use crate::git_support::SCRUBBED;
use crate::team_auth::TOKEN;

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
    // Git can't add a repository without a commit.
    sb.git(&col, &["init", "-q", "empty"]);
    let before = kept(&sb, &col);
    respell(&col, UPPER, LOWER);
    let said = told(commit_all(&col, "m", &sb.options()));
    assert!(said.contains("empty/"), "{said}");
    assert_eq!(kept(&sb, &col), before);
    fs::remove_dir_all(col.join("empty")).unwrap();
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

fn pulled(sb: &Sandbox, col: &Path) -> Result<RebasePulled, SyncError> {
    pull(sb, col, &sb.path().join("copies"))
}

type Go = fn(&Sandbox, &Path) -> Result<RebasePulled, SyncError>;

/// The pull is refused with `want`, and branch, files and index are as before.
fn refused(sb: &Sandbox, col: &Path, want: &str) {
    refused_by(pulled, sb, col, want);
}

fn refused_by(go: Go, sb: &Sandbox, col: &Path, want: &str) {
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

fn squashed(sb: &Sandbox, col: &Path) -> Result<RebasePulled, SyncError> {
    let copies = sb.path().join("copies");
    squash_unpushed(col, "m", &copies, &CancelFlag::new(), &sb.options())
}

/// Two unpushed commits that cancel out.
fn there_and_back(sb: &Sandbox, col: &Path) {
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

/// The remote holds `Foo.yml` and `foo.yml`, `col` only the second or neither, and `b.txt`
/// conflicts. The pull is refused until a teammate renames `Foo.yml`, and then loses nothing.
fn refused_until_parted(sb: &Sandbox, col: &Path, own: &str, team: &str) {
    refused(sb, col, &ask("Foo.yml", "foo.yml"));
    for left in ["copies", "copies.deleted"] {
        assert!(!sb.path().join(left).exists(), "{left}");
    }
    theirs(sb, &[("Foo.yml", None), ("Theirs.yml", Some("one\n"))]);
    let RebasePulled::Conflicted { paths, .. } = pulled(sb, col).unwrap() else {
        panic!("expected a conflict");
    };
    assert_eq!(kinds(&paths), [("b.txt", ConflictKind::BothChanged)]);
    assert!(clean(sb, col));
    assert!(commit_all(col, "m", &sb.options()).unwrap().is_none());
    for (name, want) in [(own, "one\n"), ("Theirs.yml", "one\n"), ("foo.yml", team)] {
        assert_eq!(text(col, name), want, "{name}");
        assert_eq!(sb.git(col, &["show", &format!("HEAD:{name}")]), want);
    }
}

// Going to the remote first would write both names into one file, although the result has one.
#[test]
fn a_conflict_after_i_rename_what_the_remote_still_holds_is_refused() {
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
        refused_until_parted(&sb, &col, "Mine.yml", team);
    }
}

#[test]
fn a_conflict_after_the_guides_steps_is_refused() {
    let sb = Sandbox::new();
    base_with(&sb, &[("b.txt", Some("base\n"))]);
    let pair = [("Foo.yml", Some("one\n")), ("foo.yml", Some("two\n"))];
    theirs(&sb, &pair);
    let col = fresh(&sb);
    if !ignores_case(&col) {
        return;
    }
    sb.git(&col, &["mv", "Foo.yml", "Foo-2.yml"]);
    sb.git(&col, &["restore", "Foo-2.yml", "foo.yml"]);
    sb.git(&col, &["commit", "-q", "-m", "Rename one"]);
    edit(&sb, &col, &[("b.txt", Some("mine\n"))]);
    theirs(&sb, &[("b.txt", Some("theirs\n"))]);
    refused_until_parted(&sb, &col, "Foo-2.yml", "two\n");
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
        let base = [("b.txt", Some("base\n")), (from, Some("text\n"))];
        let col = base_with(&sb, &base);
        edit(&sb, &col, &[("b.txt", Some("mine\n"))]);
        // Through a third name, so that git sees the new spelling.
        for (old, new) in [(from, "between"), ("between", to)] {
            fs::remove_file(col.join(old)).unwrap();
            if let Some((folder, _)) = old.split_once('/') {
                fs::remove_dir(col.join(folder)).unwrap();
            }
            edit(&sb, &col, &[(new, Some("text\n"))]);
        }
        theirs(&sb, &[("b.txt", Some("theirs\n"))]);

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
