//! The Recycle Bin on a real Windows machine: a local item goes there and comes back, and one on
//! a network share, which has no bin, stays where it is.

use apinata_core::{Collection, ItemPath, SystemTrash, Trash, TrashError, TrashHandle, TreeError};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;
use tempfile::TempDir;

/// Held by each test: the tests share one Recycle Bin, and listing it may fail while another test's
/// item is on its way in or out.
fn the_bin() -> MutexGuard<'static, ()> {
    static BIN: Mutex<()> = Mutex::new(());
    BIN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Runs one shell call on its own thread and fails when it takes over a minute, which is what a
/// dialog nobody can answer looks like.
fn bounded<T: Send + 'static>(what: &str, call: impl FnOnce() -> T + Send + 'static) -> T {
    let (done, result) = mpsc::channel();
    std::thread::spawn(move || done.send(call()));
    match result.recv_timeout(Duration::from_secs(60)) {
        Ok(value) => value,
        Err(RecvTimeoutError::Timeout) => {
            panic!("{what} did not return within 60 s; is a dialog waiting for an answer?")
        }
        Err(RecvTimeoutError::Disconnected) => panic!("{what} panicked; see its message above"),
    }
}

fn trash(path: &Path) -> Result<TrashHandle, TrashError> {
    let path = path.to_path_buf();
    bounded("trashing", move || SystemTrash::new().trash(&path))
}

fn restore(handle: &TrashHandle) -> Result<(), TrashError> {
    let handle = handle.clone();
    bounded("restoring", move || SystemTrash::new().restore(&handle))
}

/// Trashes `item` and puts it back, naming the step that went wrong.
fn round_trip(item: &Path) {
    let handle =
        trash(item).unwrap_or_else(|e| panic!("{} was not trashed: {e:?}", item.display()));
    assert!(!item.exists(), "{} is still there", item.display());
    assert!(
        !handle.id().is_empty(),
        "{} was trashed, but the Recycle Bin lists no new entry for it: {handle:?}",
        item.display()
    );
    restore(&handle).unwrap_or_else(|e| panic!("{handle:?} was not restored: {e:?}"));
}

#[test]
fn a_file_goes_to_the_recycle_bin_and_comes_back() {
    let _bin = the_bin();
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("a.yml");
    fs::write(&file, "x").unwrap();
    round_trip(&file);
    assert_eq!(fs::read_to_string(&file).unwrap(), "x");
}

#[test]
fn a_folder_goes_to_the_recycle_bin_and_comes_back_with_its_files() {
    let _bin = the_bin();
    let dir = TempDir::new().unwrap();
    let folder = dir.path().join("users");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("get.yml"), "x").unwrap();
    round_trip(&folder);
    assert_eq!(fs::read_to_string(folder.join("get.yml")).unwrap(), "x");
}

/// The local `path` through this machine's administrative share: `C:\dir` as
/// `\\localhost\C$\dir`.
fn over_the_share(path: &Path) -> PathBuf {
    let full = path.canonicalize().unwrap();
    let text = full.to_str().expect("a UTF-8 temporary directory");
    let local = text.strip_prefix(r"\\?\").unwrap_or(text);
    let (drive, rest) = local
        .split_once(':')
        .unwrap_or_else(|| panic!("the temporary directory is not on a drive: {text}"));
    PathBuf::from(format!(r"\\localhost\{drive}${rest}"))
}

#[test]
fn a_file_on_a_network_share_stays_and_the_refusal_says_why() {
    let _bin = the_bin();
    let dir = TempDir::new().unwrap();
    let local = dir.path().join("a.yml");
    fs::write(&local, "x").unwrap();
    let shared = over_the_share(&local);
    // This test must run, so an unreachable share is a failure and never a skip.
    let seen = fs::read_to_string(&shared)
        .unwrap_or_else(|e| panic!("the share is unreachable: {}: {e}", shared.display()));
    assert_eq!(seen, "x");

    let got = trash(&shared);
    assert!(local.exists(), "the file is gone: {got:?}");
    assert_eq!(fs::read_to_string(&local).unwrap(), "x");
    match got {
        Err(TrashError::CannotHold(why)) => {
            assert_eq!(why, "there is no Recycle Bin for this location");
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[test]
fn a_request_on_a_network_share_is_refused_then_deleted_for_good() {
    let _bin = the_bin();
    let dir = TempDir::new().unwrap();
    let root = "opencollection: \"1.0.0\"\ninfo:\n  name: c\n";
    let request =
        "info:\n  name: a\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: https://x.test/a\n";
    fs::write(dir.path().join("opencollection.yml"), root).unwrap();
    fs::write(dir.path().join("a.yml"), request).unwrap();
    let local = dir.path().join("a.yml");
    let shared = over_the_share(dir.path());
    bounded("the delete", move || {
        let item = ItemPath::new("a.yml").unwrap();
        let mut c = Collection::open(&shared).unwrap();
        let err = c.trash(&item, &SystemTrash::new()).unwrap_err();
        assert!(matches!(err, TreeError::TrashCannotHold { .. }), "{err:?}");
        assert_eq!(fs::read_to_string(shared.join("a.yml")).unwrap(), request);
        c.delete_for_good(&item, false).unwrap();
    });
    assert!(!local.exists());
}
