//! Replacing a file with a finished one, also while another program has it open.

use std::fs;
use std::io::{self, Write as _};
use std::path::Path;
#[cfg(any(windows, test))]
use std::time::Duration;
use tempfile::NamedTempFile;

/// Replaces `path` with `bytes` through a synced temporary file beside it, creating the folder.
/// The file is mode 0600 on Unix, and a symlink at `path` is replaced, not followed.
pub fn replace_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    let mut temp = NamedTempFile::new_in(parent)?;
    temp.write_all(bytes)?;
    // Synced before the rename, so a power cut never leaves the new name on an empty file.
    temp.as_file().sync_all()?;
    persist_over(temp, path)
}

/// Moves a finished temporary file over `to`, keeping its mode; removes it on failure.
#[cfg(not(windows))]
pub(crate) fn persist_over(temp: NamedTempFile, to: &Path) -> io::Result<()> {
    temp.persist(to).map(drop).map_err(|e| e.error)
}

/// Moves a finished temporary file over `to`, keeping its mode; removes it on failure.
#[cfg(windows)]
pub(crate) fn persist_over(temp: NamedTempFile, to: &Path) -> io::Result<()> {
    // `persist` cannot replace a file that is open at all, even one shared for deletion, but
    // `fs::rename` can. Keeping the file also clears its temporary attribute.
    let (file, from) = temp.keep().map_err(|e| e.error)?;
    drop(file);
    let renamed = rename_over(&from, to);
    if renamed.is_err() {
        // Best effort: the rename's error is the one worth reporting.
        let _ = fs::remove_file(&from);
    }
    renamed
}

/// Renames `from` over `to`. On Windows it waits up to 250 ms for a program that holds `to`.
#[cfg(not(windows))]
pub(crate) fn rename_over(from: &Path, to: &Path) -> io::Result<()> {
    fs::rename(from, to)
}

/// Renames `from` over `to`. On Windows it waits up to 250 ms for a program that holds `to`.
#[cfg(windows)]
pub(crate) fn rename_over(from: &Path, to: &Path) -> io::Result<()> {
    rename_with(from, to, |pause| {
        #[cfg(test)]
        holders::let_go(to);
        std::thread::sleep(pause);
    })
}

/// `rename_over` with its pause passed in.
#[cfg(windows)]
fn rename_with(from: &Path, to: &Path, sleep: impl FnMut(Duration)) -> io::Result<()> {
    retry(|| fs::rename(from, to), |error| may_pass(error, to), sleep)
}

/// Whether `error` may go away by itself: another program holds `to`, which is neither
/// read-only nor a folder.
#[cfg(windows)]
fn may_pass(error: &io::Error, to: &Path) -> bool {
    const ACCESS_DENIED: i32 = 5;
    const SHARING_VIOLATION: i32 = 32;
    if !matches!(
        error.raw_os_error(),
        Some(ACCESS_DENIED | SHARING_VIOLATION)
    ) {
        return false;
    }
    // The link itself, as a rename replaces a link and not what it points at.
    fs::symlink_metadata(to).map_or(true, |meta| {
        !meta.is_dir() && !meta.permissions().readonly()
    })
}

/// Runs `op` until it succeeds, fails with an error that cannot pass, or the pauses, each twice
/// as long as the one before, reach 250 ms. The last failure is returned.
#[cfg(any(windows, test))]
fn retry(
    mut op: impl FnMut() -> io::Result<()>,
    may_pass: impl Fn(&io::Error) -> bool,
    mut sleep: impl FnMut(Duration),
) -> io::Result<()> {
    let mut left = Duration::from_millis(250);
    let mut pause = Duration::from_millis(1);
    loop {
        match op() {
            Err(error) if !left.is_zero() && may_pass(&error) => {
                // The last pause is cut to what is left, and one more attempt follows it.
                let now = pause.min(left);
                sleep(now);
                left -= now;
                pause *= 2;
            }
            done => return done,
        }
    }
}

/// Files held open by a test until a rename onto them first pauses. Global, since a save may
/// rename on another thread.
#[cfg(all(test, windows))]
pub(crate) mod holders {
    use std::fs::{self, File};
    use std::os::windows::fs::OpenOptionsExt as _;
    use std::path::{Path, PathBuf};
    use std::sync::{Mutex, MutexGuard, PoisonError};

    static HELD: Mutex<Vec<(PathBuf, File)>> = Mutex::new(Vec::new());

    fn held() -> MutexGuard<'static, Vec<(PathBuf, File)>> {
        HELD.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Opens `path` for reading without letting others delete or replace it.
    pub(crate) fn open(path: &Path) -> File {
        const SHARE_READ_AND_WRITE: u32 = 3;
        File::options()
            .read(true)
            .share_mode(SHARE_READ_AND_WRITE)
            .open(path)
            .unwrap()
    }

    pub(crate) fn hold(path: &Path) {
        let entry = (fs::canonicalize(path).unwrap(), open(path));
        held().push(entry);
    }

    pub(crate) fn is_held(path: &Path) -> bool {
        let path = fs::canonicalize(path).unwrap();
        held().iter().any(|(p, _)| *p == path)
    }

    pub(super) fn let_go(path: &Path) {
        if let Ok(path) = fs::canonicalize(path) {
            held().retain(|(p, _)| *p != path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn failed() -> io::Error {
        io::Error::other("held")
    }

    /// Runs `retry` with an operation that fails `failures` times, and returns the result, the
    /// number of attempts and the pauses in milliseconds.
    fn run(failures: usize, may_pass: bool) -> (io::Result<()>, usize, Vec<u128>) {
        let mut attempts = 0;
        let pauses = RefCell::new(Vec::new());
        let done = retry(
            || {
                attempts += 1;
                if attempts > failures {
                    Ok(())
                } else {
                    Err(failed())
                }
            },
            |_| may_pass,
            |d| pauses.borrow_mut().push(d.as_millis()),
        );
        (done, attempts, pauses.into_inner())
    }

    fn names(dir: &Path) -> Vec<String> {
        fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn a_first_success_never_pauses() {
        let (done, attempts, pauses) = run(0, true);
        assert!(done.is_ok());
        assert_eq!((attempts, pauses), (1, vec![]));
    }

    #[test]
    fn a_passing_failure_is_retried_with_growing_pauses() {
        let (done, attempts, pauses) = run(3, true);
        assert!(done.is_ok());
        assert_eq!((attempts, pauses), (4, vec![1, 2, 4]));
    }

    #[test]
    fn a_lasting_failure_ends_after_a_quarter_second_of_pauses() {
        let (done, attempts, pauses) = run(usize::MAX, true);
        assert_eq!(done.unwrap_err().to_string(), "held");
        assert_eq!(pauses, [1, 2, 4, 8, 16, 32, 64, 123]);
        assert_eq!(pauses.iter().sum::<u128>(), 250);
        assert_eq!(attempts, 9);
    }

    #[test]
    fn a_failure_that_cannot_pass_is_returned_at_once() {
        let (done, attempts, pauses) = run(usize::MAX, false);
        assert_eq!(done.unwrap_err().to_string(), "held");
        assert_eq!((attempts, pauses), (1, vec![]));
    }

    #[test]
    fn persisting_replaces_the_target_and_leaves_no_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("t.json");
        fs::write(&target, "old").unwrap();
        let mut temp = NamedTempFile::new_in(dir.path()).unwrap();
        temp.write_all(b"new").unwrap();
        persist_over(temp, &target).unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "new");
        assert_eq!(names(dir.path()), ["t.json"]);
    }

    // A folder at the target makes the rename fail on every platform.
    #[test]
    fn a_failed_persist_removes_the_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("folder");
        fs::create_dir(&target).unwrap();
        let temp = NamedTempFile::new_in(dir.path()).unwrap();
        persist_over(temp, &target).unwrap_err();
        assert!(target.is_dir());
        assert_eq!(names(dir.path()), ["folder"]);
    }

    #[cfg(windows)]
    #[test]
    fn only_a_held_file_is_worth_waiting_for() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("t.json");
        fs::write(&file, "old").unwrap();
        let code = io::Error::from_raw_os_error;
        assert!(may_pass(&code(5), &file));
        assert!(may_pass(&code(32), &file));
        assert!(!may_pass(&code(2), &file));
        assert!(!may_pass(&code(5), dir.path()));

        let mut readonly = fs::metadata(&file).unwrap().permissions();
        readonly.set_readonly(true);
        fs::set_permissions(&file, readonly).unwrap();
        assert!(!may_pass(&code(5), &file));
    }

    // The holder lets go in the first pause, so the save fails once and succeeds on its retry.
    #[cfg(windows)]
    #[test]
    fn a_request_save_waits_for_a_brief_holder() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("r.yml");
        let text =
            "info:\n  name: r\n  type: http\nhttp:\n  method: GET\n  url: https://x.test/a\n";
        fs::write(&file, text).unwrap();
        let mut request = crate::RequestFile::load(&file).unwrap();
        request.set_url("https://x.test/b");
        holders::hold(&file);
        request.save().unwrap();
        assert!(!holders::is_held(&file), "saved without a retry");
        let back = crate::RequestFile::load(&file).unwrap();
        assert_eq!(back.url(), "https://x.test/b");
        assert_eq!(names(dir.path()), ["r.yml"]);
    }

    #[cfg(windows)]
    #[test]
    fn a_dotenv_write_waits_for_a_brief_holder() {
        let dir = tempfile::tempdir().unwrap();
        let root = "opencollection: \"1.0.0\"\ninfo:\n  name: t\n";
        fs::write(dir.path().join("opencollection.yml"), root).unwrap();
        let file = dir.path().join(".env");
        fs::write(&file, "K=old\n").unwrap();
        let mut collection = crate::Collection::open(dir.path()).unwrap();
        holders::hold(&file);
        collection.set_dotenv("K", "new").unwrap();
        assert!(!holders::is_held(&file), "written without a retry");
        assert_eq!(fs::read_to_string(&file).unwrap(), "K='new'\n");
    }

    #[cfg(windows)]
    #[test]
    fn a_brief_holder_is_waited_for() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("new"), dir.path().join("t.json"));
        fs::write(&from, "new").unwrap();
        fs::write(&to, "old").unwrap();
        let mut held = Some(holders::open(&to));
        let mut pauses = 0;
        rename_with(&from, &to, |_| {
            pauses += 1;
            held = None;
        })
        .unwrap();
        assert_eq!(pauses, 1);
        assert_eq!(fs::read_to_string(&to).unwrap(), "new");
        assert_eq!(names(dir.path()), ["t.json"]);
    }
}
