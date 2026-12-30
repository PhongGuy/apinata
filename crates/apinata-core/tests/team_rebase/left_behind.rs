//! Files the team deleted or renamed that could not be removed here.

use super::half_done::text;
use super::*;
#[cfg(unix)]
use crate::common;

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
        drop(holder);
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
