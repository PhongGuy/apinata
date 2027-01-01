//! Files the team deleted or renamed that could not be removed here.

#[cfg(unix)]
use super::case_pairs::{squashed, there_and_back};
#[cfg(unix)]
use super::half_done::LEFT;
use super::half_done::{marked, text};
#[cfg(unix)]
use super::replay::signed;
use super::*;
#[cfg(unix)]
use crate::common;
#[cfg(unix)]
use crate::git_support::real_git;
#[cfg(unix)]
use crate::git_sync::wrapped;

use apinata_core::{CommitError, GitError, commit_all};
#[cfg(unix)]
use apinata_core::{
    GitOptions, branches, commit, discard, ignore_dotenv, squash_unpushed, stage, switch_branch,
};

/// A pull by team sync or, with `by_hand`, the one behind the Pull button and `git pull`.
fn go(sb: &Sandbox, col: &Path, by_hand: bool) {
    if by_hand {
        apinata_core::pull(col, &CancelFlag::new(), &sb.options()).unwrap();
    } else {
        pull(sb, col, &sb.path().join("copies")).unwrap();
    }
}

/// A clone, and the tip of a teammate who deleted `ro/gone.yml` and added `new.yml`.
fn deletes(sb: &Sandbox) -> (PathBuf, String) {
    let col = base_with(sb, &[("ro/gone.yml", Some("theirs\n"))]);
    let tip = teammate(sb, &[("ro/gone.yml", None), ("new.yml", Some("new\n"))]);
    (col, tip)
}

#[cfg(unix)]
#[test]
fn a_file_in_a_locked_folder_does_not_stop_a_pull() {
    for by_hand in [false, true] {
        let sb = Sandbox::new();
        let (col, tip) = deletes(&sb);
        let guard = common::ModeGuard::set(col.join("ro"), 0o555);
        go(&sb, &col, by_hand);
        assert_eq!(rev(&sb, &col, "HEAD"), tip, "by hand: {by_hand}");
        assert_eq!(text(&col, "new.yml"), "new\n");
        assert_eq!(text(&col, "ro/gone.yml"), "theirs\n");
        guard.restore();
    }
}

/// Open `path` as a program does that lets others read and write the file, but not delete it.
#[cfg(windows)]
fn hold(path: &Path) -> fs::File {
    use std::os::windows::fs::OpenOptionsExt as _;
    // FILE_SHARE_READ and FILE_SHARE_WRITE.
    let mut options = fs::OpenOptions::new();
    options.read(true).share_mode(3).open(path).unwrap()
}

#[cfg(windows)]
#[test]
fn a_held_file_does_not_stop_a_pull() {
    for by_hand in [false, true] {
        let sb = Sandbox::new();
        let (col, tip) = deletes(&sb);
        let holder = hold(&col.join("ro/gone.yml"));
        let took = timed(|| go(&sb, &col, by_hand));
        assert_eq!(rev(&sb, &col, "HEAD"), tip, "by hand: {by_hand}");
        assert_eq!(text(&col, "new.yml"), "new\n");
        assert_eq!(text(&col, "ro/gone.yml"), "theirs\n");
        let got = commit_all(&col, "m", &sb.options());
        assert!(
            matches!(&got, Err(CommitError::Git(GitError::NotRemoved { path, .. })) if path == "ro/gone.yml"),
            "{got:?}"
        );
        drop(holder);
        assert!(commit_all(&col, "m", &sb.options()).unwrap().is_none());
        assert!(!col.join("ro").exists());
        assert!(clean(&sb, &col) && !marked(&sb, &col));
        if by_hand {
            tell_times(&sb, &col, took);
        }
    }
}

/// How many milliseconds `work` takes.
#[cfg(windows)]
fn timed(work: impl FnOnce()) -> u128 {
    let begun = std::time::Instant::now();
    work();
    begun.elapsed().as_millis()
}

/// Print how long the pull by hand took, and how long git takes for the same with that file held.
#[cfg(windows)]
fn tell_times(sb: &Sandbox, col: &Path, pull: u128) {
    use std::io::Write as _;
    sb.git(col, &["reset", "-q", "--hard", "HEAD~1"]);
    let holder = hold(&col.join("ro/gone.yml"));
    let fetch = timed(|| drop(sb.git(col, &["fetch", "-q"])));
    let merge = timed(|| drop(sb.git(col, &["merge", "-q", "--ff-only", "origin/main"])));
    drop(holder);
    // The test runner hides what `println!` says in a test that passes, but not this.
    let told = format!("pull by hand {pull} ms; git fetch {fetch} ms, git merge {merge} ms");
    writeln!(std::io::stderr(), "{told}").unwrap();
}

/// The ways to the team's tip.
#[cfg(unix)]
#[derive(Clone, Copy, Debug)]
enum Way {
    Forward,
    Signed,
    ByHand,
    Replay,
    Conflict,
    Squash,
    /// A squash of commits that cancel out.
    SquashNothing,
}

#[cfg(unix)]
const WAYS: [Way; 7] = [
    Way::Forward,
    Way::Signed,
    Way::ByHand,
    Way::Replay,
    Way::Conflict,
    Way::Squash,
    Way::SquashNothing,
];

#[cfg(unix)]
impl Way {
    /// A clone that takes this way once the teammate has deleted `ro/gone.yml` and renamed
    /// `ro/old.yml` to `new/name.yml`. The folder `ro` is closed, so neither file can go.
    fn closed(self, sb: &Sandbox) -> (PathBuf, common::ModeGuard) {
        let files = [
            ("ro/gone.yml", Some("gone\n")),
            ("ro/old.yml", Some("renamed\n")),
            ("b.txt", Some("base\n")),
        ];
        let col = base_with(sb, &files);
        match self {
            Way::Forward | Way::ByHand | Way::Squash => {}
            Way::Signed => {
                sb.git(&col, &["config", "merge.verifySignatures", "true"]);
            }
            Way::Replay => {
                edit(sb, &col, &[("c.txt", Some("c\n"))]);
            }
            Way::Conflict => {
                edit(sb, &col, &[("b.txt", Some("mine\n"))]);
            }
            Way::SquashNothing => there_and_back(sb, &col),
        }
        let edits = [
            ("ro/gone.yml", None),
            ("ro/old.yml", None),
            ("new/name.yml", Some("renamed\n")),
            ("b.txt", Some("theirs\n")),
        ];
        teammate(sb, &edits);
        let guard = common::ModeGuard::set(col.join("ro"), 0o555);
        (col, guard)
    }

    fn go(self, sb: &Sandbox, col: &Path) {
        let (copies, cancel) = (sb.path().join("copies"), CancelFlag::new());
        let done = match self {
            Way::ByHand => {
                go(sb, col, true);
                return;
            }
            Way::Signed => rebase_pull(col, &copies, &cancel, &signed(sb, "signed", ":")),
            Way::Squash | Way::SquashNothing => squashed(sb, col),
            _ => pull(sb, col, &copies),
        };
        let conflicted = matches!(done, Ok(RebasePulled::Conflicted { .. }));
        assert_eq!(conflicted, matches!(self, Way::Conflict), "{done:?}");
        done.unwrap();
    }
}

#[cfg(unix)]
#[test]
fn a_file_that_cannot_be_removed_is_not_committed_and_goes_at_the_next_try() {
    for way in WAYS {
        let sb = Sandbox::new();
        let (col, guard) = way.closed(&sb);
        way.go(&sb, &col);
        assert_eq!(text(&col, "b.txt"), "theirs\n", "{way:?}");
        assert_eq!(text(&col, "new/name.yml"), "renamed\n");
        if let Way::Conflict = way {
            assert_eq!(text(&sb.path().join("copies"), "b.txt"), "mine\n");
        }
        let head = rev(&sb, &col, "HEAD");
        write(&col, "own.yml", "mine\n");
        let got = commit_all(&col, "m", &sb.options());
        match &got {
            Err(CommitError::Git(GitError::NotRemoved { path, .. })) => {
                assert_eq!(path, "ro/gone.yml", "{way:?}")
            }
            other => panic!("{way:?}: {other:?}"),
        }
        assert_eq!(rev(&sb, &col, "HEAD"), head, "{way:?}");
        guard.restore();
        commit_all(&col, "m", &sb.options()).unwrap().unwrap();
        let names = sb.git(&col, &["show", "--name-only", "--format=", "HEAD"]);
        assert_eq!(names, "own.yml\n", "{way:?}");
        assert!(!col.join("ro").exists(), "{way:?}");
        assert!(clean(&sb, &col) && !marked(&sb, &col), "{way:?}");
    }
}

#[cfg(unix)]
#[test]
fn an_amended_tip_does_not_bring_a_stuck_file_back() {
    let sb = Sandbox::new();
    let (col, guard) = Way::Forward.closed(&sb);
    Way::Forward.go(&sb, &col);
    sb.git(&col, &["commit", "-q", "--amend", "-m", "mine"]);
    write(&col, "own.yml", "mine\n");
    let got = commit_all(&col, "m", &sb.options());
    assert!(
        matches!(&got, Err(CommitError::Git(GitError::NotRemoved { path, .. })) if path == "ro/gone.yml"),
        "{got:?}"
    );
    guard.restore();
    commit_all(&col, "m", &sb.options()).unwrap().unwrap();
    let names = sb.git(&col, &["show", "--name-only", "--format=", "HEAD"]);
    assert_eq!(names, "own.yml\n");
    assert!(clean(&sb, &col) && !marked(&sb, &col));
}

/// The shell lines of another window that takes the branch along with git's `step` and leaves its
/// record of the stuck files.
#[cfg(unix)]
fn other_window(step: &str) -> String {
    let git = format!("'{}'", real_git().display());
    format!(
        "local=$({git} rev-parse HEAD); {git} {step} -q origin/main; \
         id=$({git} commit-tree 'HEAD^{{tree}}' -p \"$local\" -p HEAD -m x); \
         {git} update-ref {LEFT} \"$id\""
    )
}

// The other window finishes between both looks at HEAD.
#[cfg(unix)]
#[test]
fn a_pull_by_hand_names_what_another_window_left() {
    let sb = Sandbox::new();
    let (col, guard) = Way::ByHand.closed(&sb);
    let other = other_window("merge --ff-only");
    let (opts, _) = wrapped(&sb, "other", "commit-tree", &other, "");
    let told = apinata_core::pull(&col, &CancelFlag::new(), &opts).unwrap_err();
    assert!(matches!(told, SyncError::NotRemoved { .. }), "{told:?}");
    let told = told.to_string();
    assert!(told.starts_with(STUCK) && told.ends_with(WAITS), "{told}");
    assert_eq!(rev(&sb, &col, "HEAD"), rev(&sb, &col, "origin/main"));
    guard.restore();
    let done = apinata_core::pull(&col, &CancelFlag::new(), &sb.options()).unwrap();
    assert_eq!((done.left, done.from), (None, done.to));
    assert!(clean(&sb, &col) && !marked(&sb, &col));
}

#[cfg(unix)]
#[test]
fn a_squash_stops_when_another_window_pulled_meanwhile() {
    let sb = Sandbox::new();
    let (col, guard) = Way::Replay.closed(&sb);
    let other = other_window("rebase");
    let (opts, _) = wrapped(&sb, "other", "fetch", "", &other);
    let copies = sb.path().join("copies");
    let got = squash_unpushed(&col, "m", &copies, &CancelFlag::new(), &opts);
    assert!(matches!(got, Err(SyncError::Dirty)), "{got:?}");
    assert_eq!(rev(&sb, &col, "HEAD^"), rev(&sb, &col, "origin/main"));
    assert_ne!(sb.git(&col, &["for-each-ref", LEFT]), "");
    guard.restore();
    assert!(commit_all(&col, "m", &sb.options()).unwrap().is_none());
    assert!(!col.join("ro").exists());
    assert!(clean(&sb, &col) && !marked(&sb, &col));
}

/// What every gate says while `ro/gone.yml` is stuck, up to the system's reason.
#[cfg(unix)]
const STUCK: &str = "ro/gone.yml is not in the version you have checked out, but the old file could not be \
     removed here: ";
/// What the pull that left it says instead, before [`DONE`].
#[cfg(unix)]
const TEAM: &str =
    "ro/gone.yml was deleted or renamed by your team but could not be removed here: ";
#[cfg(unix)]
const WAITS: &str =
    " delete it yourself, then try again. Commits, pulls and switches wait until it is gone.";
#[cfg(unix)]
const DONE: &str = " delete it yourself, then try again. Everything else is up to date.";

#[cfg(unix)]
#[test]
fn every_gate_names_the_stuck_file() {
    type Call = fn(&Path, &GitOptions, &Path) -> Result<(), String>;
    fn told<T, E: std::fmt::Display>(got: Result<T, E>) -> Result<(), String> {
        got.map(drop).map_err(|e| e.to_string())
    }
    let calls: [(&str, Call); 9] = [
        ("commit_all", |c, o, _| told(commit_all(c, "m", o))),
        ("commit", |c, o, _| told(commit(c, "m", o))),
        ("stage", |c, o, _| told(stage(c, &["own.yml"], o))),
        ("discard", |c, o, _| {
            told(discard(c, &["own.yml"], &common::NoBinHere, o))
        }),
        ("ignore_dotenv", |c, o, _| told(ignore_dotenv(c, o))),
        ("pull", |c, o, _| {
            told(apinata_core::pull(c, &CancelFlag::new(), o))
        }),
        ("rebase_pull", |c, o, copies| {
            told(rebase_pull(c, copies, &CancelFlag::new(), o))
        }),
        ("squash_unpushed", |c, o, copies| {
            told(squash_unpushed(c, "m", copies, &CancelFlag::new(), o))
        }),
        ("switch_branch", |c, o, _| {
            let rows = branches(c, o).unwrap();
            let row = rows.iter().find(|b| b.local.as_deref() == Some("other"));
            told(switch_branch(c, row.unwrap(), o))
        }),
    ];
    let sb = Sandbox::new();
    let (col, guard) = Way::Forward.closed(&sb);
    sb.git(&col, &["branch", "other"]);
    Way::Forward.go(&sb, &col);
    write(&col, "own.yml", "mine\n");
    let before = (rev(&sb, &col, "HEAD"), sb.git(&col, &["status", "-s"]));
    for (name, call) in calls {
        let told = call(&col, &sb.options(), &sb.path().join("copies")).unwrap_err();
        assert!(told.starts_with(STUCK), "{name}: {told}");
        assert!(told.ends_with(WAITS), "{name}: {told}");
        let now = (rev(&sb, &col, "HEAD"), sb.git(&col, &["status", "-s"]));
        assert_eq!(now, before, "{name}");
        assert!(marked(&sb, &col), "{name}");
    }
    guard.restore();
}

#[cfg(unix)]
#[test]
fn a_pull_keeps_the_kind_of_the_error() {
    let sb = Sandbox::new();
    let (col, guard) = Way::Forward.closed(&sb);
    Way::Forward.go(&sb, &col);
    let by_hand = apinata_core::pull(&col, &CancelFlag::new(), &sb.options()).map(drop);
    let by_team = pull(&sb, &col, &sb.path().join("copies")).map(drop);
    let squash = squashed(&sb, &col).map(drop);
    for got in [by_hand, by_team, squash] {
        assert!(
            matches!(&got, Err(SyncError::NotRemoved { path, .. }) if path == "ro/gone.yml"),
            "{got:?}"
        );
    }
    guard.restore();
}

#[cfg(unix)]
#[test]
fn a_pull_by_hand_says_what_it_left() {
    let sb = Sandbox::new();
    let (col, guard) = Way::ByHand.closed(&sb);
    let by_hand = || apinata_core::pull(&col, &CancelFlag::new(), &sb.options());
    let done = by_hand().unwrap();
    assert_eq!(done.to, rev(&sb, &col, "origin/main"));
    let left = done.left.unwrap();
    assert!(left.starts_with(TEAM), "{left}");
    assert!(left.ends_with(DONE), "{left}");
    assert!(
        left.contains("; 1 more file is stuck too. Close "),
        "{left}"
    );
    let again = by_hand().unwrap_err().to_string();
    assert!(
        again.starts_with(STUCK) && again.ends_with(WAITS),
        "{again}"
    );
    guard.restore();
    let done = by_hand().unwrap();
    assert_eq!((done.left, done.from), (None, done.to));
    assert!(clean(&sb, &col));
}

#[cfg(unix)]
#[test]
fn a_second_pull_waits_for_the_first_file() {
    for by_hand in [false, true] {
        let sb = Sandbox::new();
        let (col, guard) = Way::Forward.closed(&sb);
        go(&sb, &col, by_hand);
        let first = rev(&sb, &col, "HEAD");
        let records = || {
            let format = "--format=%(refname) %(objectname)";
            sb.git(&col, &["for-each-ref", format, "refs/worktree"])
        };
        let one = records();
        assert!(
            one.starts_with("refs/worktree/apinata-left ") && one.lines().count() == 1,
            "{one}"
        );
        let tip = teammate(&sb, &[("later.yml", Some("later\n"))]);
        for _ in 0..2 {
            let got = if by_hand {
                apinata_core::pull(&col, &CancelFlag::new(), &sb.options()).map(drop)
            } else {
                pull(&sb, &col, &sb.path().join("copies")).map(drop)
            };
            assert!(matches!(got, Err(SyncError::NotRemoved { .. })), "{got:?}");
            assert_eq!(
                (rev(&sb, &col, "HEAD"), records()),
                (first.clone(), one.clone())
            );
        }
        guard.restore();
        go(&sb, &col, by_hand);
        assert_eq!(rev(&sb, &col, "HEAD"), tip, "by hand: {by_hand}");
        assert_eq!(text(&col, "later.yml"), "later\n");
        assert!(!col.join("ro").exists());
        assert!(clean(&sb, &col) && !marked(&sb, &col));
    }
}

// Git before 2.35 removes the folder it was started in, here the collection's own.
#[cfg(unix)]
#[test]
fn a_pull_that_takes_the_collections_folder_along_still_names_the_stuck_file() {
    let sb = Sandbox::new();
    let files = [
        ("api/r.yml", Some("r\n")),
        ("ro/gone.yml", Some("theirs\n")),
    ];
    let col = base_with(&sb, &files);
    let edits = [
        ("api/r.yml", None),
        ("apis/r.yml", Some("r\n")),
        ("ro/gone.yml", None),
    ];
    let tip = teammate(&sb, &edits);
    let guard = common::ModeGuard::set(col.join("ro"), 0o555);
    let api = col.join("api");
    let takes = format!("rm -rf '{}'", api.display());
    let (opts, _) = wrapped(&sb, "takes", "merge", ":", &takes);
    let done = apinata_core::pull(&api, &CancelFlag::new(), &opts).unwrap();
    assert!(!api.exists());
    assert_eq!((&done.to, &rev(&sb, &col, "HEAD")), (&tip, &tip));
    let told = done.left.expect("the stuck file is named");
    assert!(told.starts_with(TEAM) && told.ends_with(DONE), "{told}");
    // A later pull finds a replaced history by this note.
    let note = [
        "for-each-ref",
        "--format=%(objectname)",
        "refs/apinata/team/",
    ];
    assert_eq!(sb.git(&col, &note).trim(), tip);
    guard.restore();
}

// The pull removed both, so whoever puts one back wants it, whether the team ignores it now or not.
#[cfg(unix)]
#[test]
fn a_file_put_back_stays_while_another_is_stuck() {
    for by_hand in [false, true] {
        let sb = Sandbox::new();
        let names = ["ro/x.yml", "y.yml", "z.yml"];
        let col = base_with(&sb, &names.map(|name| (name, Some("theirs\n"))));
        let mut edits = names.map(|name| (name, None)).to_vec();
        edits.push((".gitignore", Some("y.yml\n")));
        teammate(&sb, &edits);
        let guard = common::ModeGuard::set(col.join("ro"), 0o555);
        go(&sb, &col, by_hand);
        assert!(!col.join("y.yml").exists() && !col.join("z.yml").exists());
        for name in ["y.yml", "z.yml"] {
            write(&col, name, "theirs\n");
        }
        let pulled = if by_hand {
            apinata_core::pull(&col, &CancelFlag::new(), &sb.options()).map(drop)
        } else {
            pull(&sb, &col, &sb.path().join("copies")).map(drop)
        };
        assert!(
            matches!(&pulled, Err(SyncError::NotRemoved { path, .. }) if path == "ro/x.yml"),
            "{pulled:?}"
        );
        let got = commit_all(&col, "m", &sb.options());
        assert!(
            matches!(&got, Err(CommitError::Git(GitError::NotRemoved { path, .. })) if path == "ro/x.yml"),
            "{got:?}"
        );
        for name in ["y.yml", "z.yml"] {
            assert_eq!(text(&col, name), "theirs\n", "by hand: {by_hand}");
        }
        guard.restore();
        // The stuck file goes and is not committed; the one put back is the person's own by now.
        commit_all(&col, "m", &sb.options()).unwrap().unwrap();
        let names = sb.git(&col, &["show", "--name-only", "--format=", "HEAD"]);
        assert_eq!(names, "z.yml\n");
        assert_eq!(text(&col, "y.yml"), "theirs\n");
        assert!(!col.join("ro").exists());
        assert!(clean(&sb, &col) && !marked(&sb, &col));
    }
}

#[cfg(unix)]
#[test]
fn a_stuck_file_that_the_team_ignores_now_stops_nothing() {
    for by_hand in [false, true] {
        let sb = Sandbox::new();
        let col = base_with(&sb, &[("ro/x.yml", Some("theirs\n"))]);
        teammate(&sb, &[("ro/x.yml", None), (".gitignore", Some("ro/\n"))]);
        let guard = common::ModeGuard::set(col.join("ro"), 0o555);
        go(&sb, &col, by_hand);
        assert!(!marked(&sb, &col), "by hand: {by_hand}");
        write(&col, "own.yml", "mine\n");
        commit_all(&col, "m", &sb.options()).unwrap().unwrap();
        let names = sb.git(&col, &["show", "--name-only", "--format=", "HEAD"]);
        assert_eq!(names, "own.yml\n");
        sb.git(&col, &["push", "-q"]);
        let tip = teammate(&sb, &[("later.yml", Some("later\n"))]);
        go(&sb, &col, by_hand);
        assert_eq!(rev(&sb, &col, "HEAD"), tip);
        assert_eq!(text(&col, "ro/x.yml"), "theirs\n");
        assert!(clean(&sb, &col));
        guard.restore();
    }
}

// The stuck rule still hides the file, and once it is gone nothing would.
#[cfg(unix)]
#[test]
fn a_file_hidden_by_a_rule_that_is_stuck_too_goes_with_it() {
    for by_hand in [false, true] {
        let sb = Sandbox::new();
        let col = base_with(&sb, &[("ro/x.yml", Some("theirs\n"))]);
        teammate(&sb, &[("ro/.gitignore", Some("*.yml\n"))]);
        go(&sb, &col, by_hand);
        let tip = teammate(&sb, &[("ro/x.yml", None), ("ro/.gitignore", None)]);
        let guard = common::ModeGuard::set(col.join("ro"), 0o555);
        go(&sb, &col, by_hand);
        assert!(marked(&sb, &col), "by hand: {by_hand}");
        guard.restore();
        go(&sb, &col, by_hand);
        assert!(!col.join("ro").exists(), "by hand: {by_hand}");
        assert!(commit_all(&col, "m", &sb.options()).unwrap().is_none());
        assert_eq!(rev(&sb, &col, "HEAD"), tip);
        assert!(clean(&sb, &col) && !marked(&sb, &col));
    }
}
