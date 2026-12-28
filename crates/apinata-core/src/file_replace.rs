//! Replacing a file with a finished one, also while another program has it open.

use crate::document::temp_path;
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

/// Who may read a file that [`write_replacing`] creates, on Unix.
#[derive(Clone, Copy)]
pub(crate) enum NewFile {
    /// Its owner only, as `.env` holds secrets.
    Private,
    /// Whoever the umask lets, as for any other new file.
    Shared,
}

/// Replace `path` through a temporary file and a rename, keeping an existing file's mode;
/// `new_file` decides the mode of a new one. A rename that has to wait fails once `path` no
/// longer matches `seen`.
pub(crate) fn write_replacing(
    path: &Path,
    bytes: &[u8],
    seen: Fingerprint,
    #[cfg_attr(not(unix), expect(unused_variables, reason = "modes are Unix only"))]
    new_file: NewFile,
) -> io::Result<()> {
    let existing = match fs::metadata(path) {
        Ok(meta) => Some(meta.permissions()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    let temp = temp_path(path);
    let _ = fs::remove_file(&temp);
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(match new_file {
            NewFile::Private => 0o600,
            NewFile::Shared => 0o666,
        });
    }
    // A name that is taken again belongs to another save, so nothing is removed then.
    let mut file = options.open(&temp)?;
    let written = file
        .write_all(bytes)
        .and_then(|()| file.sync_all())
        .and_then(|()| existing.map_or(Ok(()), |permissions| file.set_permissions(permissions)));
    drop(file);
    if written.is_err() {
        remove_temp(&temp);
        return written;
    }
    install_temp(&temp, path, Some(seen))
}

/// Moves a finished temporary file over `to`, keeping its mode; removes it on failure.
#[cfg(not(windows))]
pub(crate) fn persist_over(temp: NamedTempFile, to: &Path) -> io::Result<()> {
    #[expect(
        clippy::disallowed_methods,
        reason = "off Windows a rename replaces an open file"
    )]
    temp.persist(to).map(drop).map_err(|e| e.error)
}

/// Moves a finished temporary file over `to`, keeping its mode; removes it on failure.
#[cfg(windows)]
pub(crate) fn persist_over(temp: NamedTempFile, to: &Path) -> io::Result<()> {
    // `persist` cannot replace a file that is open at all, even one shared for deletion, but
    // `fs::rename` can. Keeping the file also clears its temporary attribute.
    let (file, from) = temp.keep().map_err(|e| e.error)?;
    drop(file);
    install_temp(&from, to, None)
}

/// Removes a temporary file after a failed save, as well as it can. On Windows it waits up to
/// 250 ms for a program that holds the file.
pub(crate) fn remove_temp(path: &Path) {
    remove_temp_while(path, || true);
}

/// `remove_temp`, giving up once the file at `path` is no longer `ours`.
#[cfg(not(windows))]
fn remove_temp_while(path: &Path, ours: impl Fn() -> bool) {
    if ours() {
        let _ = fs::remove_file(path);
    }
}

/// `remove_temp`, giving up once the file at `path` is no longer `ours`.
#[cfg(windows)]
fn remove_temp_while(path: &Path, ours: impl Fn() -> bool) {
    if !ours() {
        return;
    }
    // Not `may_pass`: a read-only temporary file can be removed once nothing holds it.
    let _ = retry(
        || fs::remove_file(path),
        is_held_error,
        ours,
        |time| {
            #[cfg(test)]
            holders::let_go(path);
            std::thread::sleep(time);
        },
    );
}

/// What a path held at one moment, to notice a change made while a rename onto it waits. Only
/// Windows waits, so elsewhere it is empty and reads nothing.
pub(crate) struct Fingerprint {
    #[cfg(windows)]
    state: State,
}

#[cfg(windows)]
enum State {
    Missing,
    Present {
        length: u64,
        written: u64,
    },
    /// The path could not be read, so nothing can be said to equal it.
    Unknown,
}

#[cfg(not(windows))]
impl Fingerprint {
    pub(crate) fn of(_path: &Path) -> Fingerprint {
        Fingerprint {}
    }

    fn still_matches(&self, _path: &Path) -> bool {
        true
    }
}

#[cfg(windows)]
impl Fingerprint {
    pub(crate) fn of(path: &Path) -> Fingerprint {
        use std::os::windows::fs::MetadataExt as _;
        // No creation time: Windows gives a file recreated under the same name the old one.
        let state = match fs::symlink_metadata(path) {
            Ok(meta) => State::Present {
                length: meta.file_size(),
                written: meta.last_write_time(),
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => State::Missing,
            Err(_) => State::Unknown,
        };
        Fingerprint { state }
    }

    /// Whether `path` is still as it was; false when that cannot be told.
    fn still_matches(&self, path: &Path) -> bool {
        match (&self.state, Fingerprint::of(path).state) {
            (State::Missing, State::Missing) => true,
            (
                State::Present { length, written },
                State::Present {
                    length: length_now,
                    written: written_now,
                },
            ) => *length == length_now && *written == written_now,
            _ => false,
        }
    }
}

/// Renames the finished file `temp` over `to` in the same folder, and removes it if that fails.
/// On Windows it waits up to 250 ms for a program that holds either, and gives up with the
/// rename's error once `temp` changes, or `to` differs from `seen`, which is by default how it
/// was before the first attempt. Another save's file at the name `temp` is left there.
pub(crate) fn install_temp(temp: &Path, to: &Path, seen: Option<Fingerprint>) -> io::Result<()> {
    rename_while(temp, to, seen, &Fingerprint::of(temp), || true)
}

/// `install_temp` for a file whose owner may cancel, which `ours` describes: makes no further
/// attempt once it is not `wanted`.
pub(crate) fn rename_while(
    temp: &Path,
    to: &Path,
    seen: Option<Fingerprint>,
    ours: &Fingerprint,
    wanted: impl Fn() -> bool,
) -> io::Result<()> {
    let renamed = if wanted() {
        rename_over(temp, to, seen, ours, wanted)
    } else {
        Err(cancelled())
    };
    // Without fingerprints only the error tells: not found means that `temp` is gone, so a file
    // that turns up there now is another save's.
    if let Err(error) = &renamed
        && (cfg!(windows) || error.kind() != io::ErrorKind::NotFound)
    {
        remove_temp_while(temp, || ours.still_matches(temp));
    }
    renamed
}

#[cfg(not(windows))]
fn rename_over(
    from: &Path,
    to: &Path,
    _seen: Option<Fingerprint>,
    _ours: &Fingerprint,
    _wanted: impl Fn() -> bool,
) -> io::Result<()> {
    fs::rename(from, to)
}

#[cfg(windows)]
fn rename_over(
    from: &Path,
    to: &Path,
    seen: Option<Fingerprint>,
    ours: &Fingerprint,
    wanted: impl Fn() -> bool,
) -> io::Result<()> {
    rename_with(from, to, seen, ours, wanted, |time| pause_rename(to, time))
}

/// Waits before the next attempt to rename a file over `to`.
#[cfg(windows)]
fn pause_rename(_to: &Path, time: Duration) {
    #[cfg(test)]
    holders::let_go(_to);
    std::thread::sleep(time);
}

fn cancelled() -> io::Error {
    io::Error::other("cancelled before the file was replaced")
}

/// `rename_over` with its pause passed in.
#[cfg(windows)]
fn rename_with(
    from: &Path,
    to: &Path,
    seen: Option<Fingerprint>,
    ours: &Fingerprint,
    wanted: impl Fn() -> bool,
    sleep: impl FnMut(Duration),
) -> io::Result<()> {
    let target = seen.unwrap_or_else(|| Fingerprint::of(to));
    retry(
        || fs::rename(from, to),
        |error| may_pass(error, to),
        // The program waited for may have been saving `to`, and another save may have reused
        // the name `from`: a retry would lose the one or install the other half-written.
        || wanted() && target.still_matches(to) && ours.still_matches(from),
        sleep,
    )
}

/// Whether `error` says that another program holds a file, or that access is denied.
#[cfg(windows)]
pub(crate) fn is_held_error(error: &io::Error) -> bool {
    const ACCESS_DENIED: i32 = 5;
    const SHARING_VIOLATION: i32 = 32;
    matches!(
        error.raw_os_error(),
        Some(ACCESS_DENIED | SHARING_VIOLATION)
    )
}

/// Whether `error` may go away by itself: another program holds `to`, which is neither
/// read-only nor a folder.
#[cfg(windows)]
fn may_pass(error: &io::Error, to: &Path) -> bool {
    // The link itself, as a rename replaces a link and not what it points at.
    is_held_error(error)
        && fs::symlink_metadata(to).map_or(true, |meta| {
            !meta.is_dir() && !meta.permissions().readonly()
        })
}

/// Runs `op` until it succeeds, fails with an error that cannot pass, something is no longer
/// `unchanged` after a pause, or the pauses, each twice as long as the one before, reach 250 ms.
/// The last failure is returned.
#[cfg(any(windows, test))]
pub(crate) fn retry(
    mut op: impl FnMut() -> io::Result<()>,
    may_pass: impl Fn(&io::Error) -> bool,
    mut unchanged: impl FnMut() -> bool,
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
                if !unchanged() {
                    return Err(error);
                }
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

    struct Holder {
        path: PathBuf,
        file: File,
        before_release: Box<dyn FnOnce() + Send>,
    }

    static HELD: Mutex<Vec<Holder>> = Mutex::new(Vec::new());

    fn held() -> MutexGuard<'static, Vec<Holder>> {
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
        hold_then(path, || {});
    }

    /// `hold`, running `before_release` while the file is still held. Others may write it then.
    pub(crate) fn hold_then(path: &Path, before_release: impl FnOnce() + Send + 'static) {
        let holder = Holder {
            path: fs::canonicalize(path).unwrap(),
            file: open(path),
            before_release: Box::new(before_release),
        };
        held().push(holder);
    }

    pub(crate) fn is_held(path: &Path) -> bool {
        let path = fs::canonicalize(path).unwrap();
        held().iter().any(|h| h.path == path)
    }

    pub(super) fn let_go(path: &Path) {
        let Ok(path) = fs::canonicalize(path) else {
            return;
        };
        let released: Vec<Holder> = held().extract_if(.., |h| h.path == path).collect();
        for holder in released {
            (holder.before_release)();
            drop(holder.file);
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
            || true,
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
    fn a_change_during_a_pause_ends_the_retry_with_the_last_error() {
        let mut attempts = 0;
        let mut unchanged = [true, false].into_iter();
        let mut pauses = Vec::new();
        let done = retry(
            || {
                attempts += 1;
                Err(io::Error::other(format!("held {attempts}")))
            },
            |_| true,
            || unchanged.next().unwrap(),
            |d| pauses.push(d.as_millis()),
        );
        assert_eq!(done.unwrap_err().to_string(), "held 2");
        assert_eq!((attempts, pauses), (2, vec![1, 2]));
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

    #[test]
    fn a_wanted_rename_replaces_the_target() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("new"), dir.path().join("t.json"));
        fs::write(&from, "new").unwrap();
        fs::write(&to, "old").unwrap();
        rename_while(&from, &to, None, &Fingerprint::of(&from), || true).unwrap();
        assert_eq!(fs::read_to_string(&to).unwrap(), "new");
        assert_eq!(names(dir.path()), ["t.json"]);
    }

    #[test]
    fn an_unwanted_rename_keeps_the_target_and_removes_the_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("new"), dir.path().join("t.json"));
        fs::write(&from, "new").unwrap();
        fs::write(&to, "old").unwrap();
        rename_while(&from, &to, None, &Fingerprint::of(&from), || false).unwrap_err();
        assert_eq!(fs::read_to_string(&to).unwrap(), "old");
        assert_eq!(names(dir.path()), ["t.json"]);
    }

    #[cfg(windows)]
    #[test]
    fn an_unwanted_rename_keeps_another_file_of_the_temporary_name() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("new"), dir.path().join("t.json"));
        fs::write(&from, "new").unwrap();
        fs::write(&to, "old").unwrap();
        let seen = Fingerprint::of(&from);
        fs::write(&from, "unfinished").unwrap();
        rename_while(&from, &to, None, &seen, || false).unwrap_err();
        assert_eq!(fs::read_to_string(&from).unwrap(), "unfinished");
        assert_eq!(fs::read_to_string(&to).unwrap(), "old");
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
        rename_with(
            &from,
            &to,
            None,
            &Fingerprint::of(&from),
            || true,
            |_| {
                pauses += 1;
                held = None;
            },
        )
        .unwrap();
        assert_eq!(pauses, 1);
        assert_eq!(fs::read_to_string(&to).unwrap(), "new");
        assert_eq!(names(dir.path()), ["t.json"]);
    }

    #[cfg(windows)]
    fn assert_held(error: &io::Error) {
        assert!(is_held_error(error), "{error:?}");
    }

    #[cfg(windows)]
    #[test]
    fn a_request_save_keeps_an_edit_made_while_it_waits() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("r.yml");
        let text =
            "info:\n  name: r\n  type: http\nhttp:\n  method: GET\n  url: https://x.test/a\n";
        fs::write(&file, text).unwrap();
        let mut request = crate::RequestFile::load(&file).unwrap();
        request.set_url("https://x.test/b");
        let edited = format!("{text}# theirs\n");
        let (path, theirs) = (file.clone(), edited.clone());
        holders::hold_then(&file, move || fs::write(path, theirs).unwrap());
        match request.save().unwrap_err() {
            crate::SaveError::Io { source, .. } => assert_held(&source),
            other => panic!("{other:?}"),
        }
        assert_eq!(fs::read_to_string(&file).unwrap(), edited);
        assert_eq!(names(dir.path()), ["r.yml"]);
    }

    /// A collection whose `.env` holds `K=old`.
    #[cfg(windows)]
    fn with_dotenv() -> (tempfile::TempDir, std::path::PathBuf, crate::Collection) {
        let dir = tempfile::tempdir().unwrap();
        let root = "opencollection: \"1.0.0\"\ninfo:\n  name: t\n";
        fs::write(dir.path().join("opencollection.yml"), root).unwrap();
        let file = dir.path().join(".env");
        fs::write(&file, "K=old\n").unwrap();
        let collection = crate::Collection::open(dir.path()).unwrap();
        (dir, file, collection)
    }

    #[cfg(windows)]
    #[test]
    fn a_dotenv_write_keeps_an_edit_made_while_it_waits() {
        let (dir, file, mut collection) = with_dotenv();
        let path = file.clone();
        holders::hold_then(&file, move || fs::write(path, "K=theirs\n").unwrap());
        assert_held(&collection.set_dotenv("K", "new").unwrap_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), "K=theirs\n");
        let mut left = names(dir.path());
        left.sort();
        assert_eq!(left, [".env", "opencollection.yml"]);
    }

    #[cfg(windows)]
    #[test]
    fn an_undo_keeps_a_gitignore_written_while_dotenv_waits() {
        let (dir, file, mut collection) = with_dotenv();
        let ignore = dir.path().join(".gitignore");
        let backup = collection.backup_dotenv().unwrap();
        assert!(collection.ensure_dotenv_ignored().unwrap());
        collection.set_dotenv("K", "new").unwrap();
        let written = collection.backup_dotenv().unwrap();
        let path = ignore.clone();
        holders::hold_then(&file, move || fs::write(path, "theirs\n").unwrap());
        let error = collection.undo_dotenv(&backup, &written).unwrap_err();
        assert!(
            error.to_string().starts_with(".gitignore changed"),
            "{error}"
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), "K=old\n");
        assert_eq!(fs::read_to_string(&ignore).unwrap(), "theirs\n");
    }

    #[cfg(windows)]
    #[test]
    fn undoing_a_write_that_gave_up_keeps_the_edit() {
        let (_dir, file, mut collection) = with_dotenv();
        let mut backup = collection.backup_dotenv().unwrap();
        let mut written = backup.clone();
        let path = file.clone();
        holders::hold_then(&file, move || fs::write(path, "K=theirs\n").unwrap());
        let entries = [("K".to_owned(), "new".to_owned())];
        let failed = collection.set_dotenv_all(&entries, &mut backup, &mut written);
        assert_held(&failed.unwrap_err());
        assert!(collection.undo_dotenv(&backup, &written).unwrap());
        assert_eq!(fs::read_to_string(&file).unwrap(), "K=theirs\n");
    }

    #[cfg(windows)]
    #[test]
    fn persisting_keeps_an_edit_made_while_it_waits() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("t.json");
        fs::write(&file, "old").unwrap();
        let path = file.clone();
        holders::hold_then(&file, move || fs::write(path, "edited").unwrap());
        assert_held(&replace_file(&file, b"new").unwrap_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), "edited");
        assert_eq!(names(dir.path()), ["t.json"]);
    }

    /// Renames `new` over `t.json`, holding `held` until the first pause, which runs `change`
    /// first. Returns the error, and what both files hold afterwards.
    #[cfg(windows)]
    fn rename_during(
        dir: &Path,
        seen: Option<Fingerprint>,
        held: &str,
        change: impl Fn(),
    ) -> (io::Error, String, String) {
        let (from, to) = (dir.join("new"), dir.join("t.json"));
        let mut holder = Some(holders::open(&dir.join(held)));
        let mut pauses = 0;
        let error = rename_with(
            &from,
            &to,
            seen,
            &Fingerprint::of(&from),
            || true,
            |_| {
                pauses += 1;
                change();
                holder = None;
            },
        )
        .unwrap_err();
        assert_eq!(pauses, 1);
        let read = |path: &Path| fs::read_to_string(path).unwrap();
        (error, read(&from), read(&to))
    }

    #[cfg(windows)]
    #[test]
    fn an_edit_before_the_first_attempt_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let to = dir.path().join("t.json");
        fs::write(dir.path().join("new"), "new").unwrap();
        fs::write(&to, "old").unwrap();
        let seen = Fingerprint::of(&to);
        fs::write(&to, "edited").unwrap();
        let (error, _, target) = rename_during(dir.path(), Some(seen), "t.json", || {});
        assert_held(&error);
        assert_eq!(target, "edited");
    }

    // The temporary file is the one held, as nothing can hold a target that is missing.
    #[cfg(windows)]
    #[test]
    fn a_file_that_appears_at_a_missing_target_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("new"), "new").unwrap();
        let appear = || fs::write(dir.path().join("t.json"), "theirs").unwrap();
        let (error, _, target) = rename_during(dir.path(), None, "new", appear);
        assert_held(&error);
        assert_eq!(target, "theirs");
    }

    #[cfg(windows)]
    #[test]
    fn a_temporary_file_swapped_while_waiting_is_never_installed() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("new"), "new").unwrap();
        fs::write(dir.path().join("t.json"), "old").unwrap();
        let swap = || fs::write(dir.path().join("new"), "half-written").unwrap();
        let (error, temp, target) = rename_during(dir.path(), None, "t.json", swap);
        assert_held(&error);
        assert_eq!((temp.as_str(), target.as_str()), ("half-written", "old"));
    }

    #[test]
    fn a_temporary_file_that_cannot_be_installed_is_removed() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("new"), dir.path().join("folder"));
        fs::write(&from, "new").unwrap();
        fs::create_dir(&to).unwrap();
        install_temp(&from, &to, None).unwrap_err();
        assert_eq!(names(dir.path()), ["folder"]);
    }

    // The holder of the target is another save, which takes the temporary name before it lets go.
    #[cfg(windows)]
    #[test]
    fn a_failed_install_spares_another_saves_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("new"), dir.path().join("t.json"));
        fs::write(&from, "new").unwrap();
        fs::write(&to, "old").unwrap();
        let temp = from.clone();
        holders::hold_then(&to, move || fs::write(temp, "half-written").unwrap());
        assert_held(&install_temp(&from, &to, None).unwrap_err());
        assert_eq!(fs::read_to_string(&from).unwrap(), "half-written");
        assert_eq!(fs::read_to_string(&to).unwrap(), "old");
    }

    // A held file can be neither removed nor created anew. A save that waits for it would release
    // the holder, and then could remove it.
    #[cfg(windows)]
    #[test]
    fn a_save_that_cannot_create_its_temporary_file_leaves_the_one_there() {
        let (dir, _, mut collection) = with_dotenv();
        let file = dir.path().join("r.yml");
        let text =
            "info:\n  name: r\n  type: http\nhttp:\n  method: GET\n  url: https://x.test/a\n";
        fs::write(&file, text).unwrap();
        let mut request = crate::RequestFile::load(&file).unwrap();
        request.set_url("https://x.test/b");
        let theirs = [".r.yml.apinata-tmp", "..env.apinata-tmp"].map(|n| dir.path().join(n));
        for temp in &theirs {
            fs::write(temp, "theirs").unwrap();
            holders::hold(temp);
        }
        request.save().unwrap_err();
        collection.set_dotenv("K", "new").unwrap_err();
        for temp in &theirs {
            assert!(holders::is_held(temp), "waited to remove {temp:?}");
            assert_eq!(fs::read_to_string(temp).unwrap(), "theirs");
            holders::let_go(temp);
        }
        assert_eq!(fs::read_to_string(&file).unwrap(), text);
        assert_eq!(
            fs::read_to_string(dir.path().join(".env")).unwrap(),
            "K=old\n"
        );
    }

    // The holder does not share deletion, so the first removal fails.
    #[cfg(windows)]
    #[test]
    fn a_briefly_held_temporary_file_is_removed() {
        let dir = tempfile::tempdir().unwrap();
        let temp = dir.path().join("temp");
        fs::write(&temp, "new").unwrap();
        holders::hold(&temp);
        remove_temp(&temp);
        assert!(names(dir.path()).is_empty());
    }
}
