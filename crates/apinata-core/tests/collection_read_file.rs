//! `Collection::read_file`, the confined reader the shells use for a file a collection records.

use crate::common::write_tree;

use apinata_core::{Collection, FileAccess, FileReadError};
use std::fs;
use std::path::Path;
use tempfile::TempDir;

const ROOT: &str = "opencollection: \"1.0.0\"\ninfo:\n  name: t\n";

// A parent folder holding `outside.json` and the collection `col` with `spec.json`.
fn layout() -> (TempDir, Collection) {
    let dir = write_tree(&[
        ("outside.json", "out"),
        ("col/opencollection.yml", ROOT),
        ("col/spec.json", "in"),
    ]);
    let c = Collection::open(dir.path().join("col")).expect("opens");
    (dir, c)
}

#[test]
fn relative_and_absolute_paths_inside_the_root_are_read() {
    let (_dir, c) = layout();
    let relative = c.read_file(Path::new("spec.json"), FileAccess::Collection);
    assert_eq!(relative.expect("read"), b"in");
    let absolute = c.read_file(&c.root().join("spec.json"), FileAccess::Collection);
    assert_eq!(absolute.expect("read"), b"in");
}

#[test]
fn paths_leaving_the_root_are_refused_under_collection_access() {
    let (dir, c) = layout();
    for given in [
        Path::new("../outside.json").to_path_buf(),
        dir.path().join("outside.json"),
        c.root().join("../outside.json"),
    ] {
        let got = c.read_file(&given, FileAccess::Collection);
        assert!(
            matches!(got, Err(FileReadError::Outside)),
            "{}: {got:?}",
            given.display()
        );
    }
}

#[test]
fn paths_leaving_the_root_are_read_under_anywhere_access() {
    let (dir, c) = layout();
    let relative = c.read_file(Path::new("../outside.json"), FileAccess::Anywhere);
    assert_eq!(relative.expect("read"), b"out");
    let absolute = c.read_file(&dir.path().join("outside.json"), FileAccess::Anywhere);
    assert_eq!(absolute.expect("read"), b"out");
}

#[test]
fn a_directory_is_an_io_error() {
    let (_dir, c) = layout();
    fs::create_dir(c.root().join("sub")).unwrap();
    let got = c.read_file(Path::new("sub"), FileAccess::Collection);
    assert!(matches!(got, Err(FileReadError::Io(_))), "{got:?}");
}

#[test]
fn a_file_over_the_import_size_limit_is_refused_without_reading_it_whole() {
    let (_dir, c) = layout();
    // Sparse, so the test never writes the bytes it claims.
    let big = fs::File::create(c.root().join("big.json")).unwrap();
    big.set_len((64 << 20) + 1).unwrap();
    for access in [FileAccess::Collection, FileAccess::Anywhere] {
        let got = c.read_file(Path::new("big.json"), access);
        let Err(FileReadError::Io(e)) = &got else {
            panic!("{access:?}: {:?}", got.map(|b| b.len()));
        };
        assert_eq!(e.kind(), std::io::ErrorKind::FileTooLarge, "{e}");
        assert_eq!(e.to_string(), "it is larger than 67108864 bytes");
    }
}

#[cfg(unix)]
mod unix {
    use super::*;
    use std::process::Command;
    use std::sync::mpsc::channel;
    use std::thread;
    use std::time::Duration;

    // Runs `job` on its own thread; one still running after 5 s fails the test, after the pipe
    // is opened read-write so a job stuck opening it gains a writer and ends.
    fn finishes<T: Send + 'static>(pipe: &Path, job: impl FnOnce() -> T + Send + 'static) -> T {
        let (done, got) = channel();
        thread::spawn(move || {
            let _ = done.send(job());
        });
        got.recv_timeout(Duration::from_secs(5))
            .unwrap_or_else(|_| {
                drop(fs::OpenOptions::new().read(true).write(true).open(pipe));
                panic!("blocked on the pipe at {}", pipe.display());
            })
    }

    #[test]
    fn a_link_leading_out_of_the_root_is_refused() {
        let (dir, c) = layout();
        std::os::unix::fs::symlink(dir.path().join("outside.json"), c.root().join("link.json"))
            .unwrap();
        let got = c.read_file(Path::new("link.json"), FileAccess::Collection);
        assert!(matches!(got, Err(FileReadError::Outside)), "{got:?}");
    }

    #[test]
    fn links_that_leave_and_reenter_the_root_are_outside() {
        let (dir, c) = layout();
        let root = c.root();
        std::os::unix::fs::symlink(root.join("spec.json"), root.join("absolute.json")).unwrap();
        std::os::unix::fs::symlink("../col/spec.json", root.join("reenter.json")).unwrap();
        std::os::unix::fs::symlink(dir.path(), root.join("up")).unwrap();
        for given in ["absolute.json", "reenter.json", "up/col/spec.json"] {
            let got = c.read_file(Path::new(given), FileAccess::Collection);
            assert!(
                matches!(got, Err(FileReadError::Outside)),
                "{given}: {got:?}"
            );
        }
    }

    #[test]
    fn a_link_to_a_device_outside_the_root_is_outside_not_a_device() {
        let (_dir, c) = layout();
        std::os::unix::fs::symlink("/dev/null", c.root().join("null.json")).unwrap();
        let got = c.read_file(Path::new("null.json"), FileAccess::Collection);
        assert!(matches!(got, Err(FileReadError::Outside)), "{got:?}");
    }

    #[test]
    fn a_folder_without_search_permission_is_an_io_error_not_outside() {
        use std::os::unix::fs::PermissionsExt;
        let (_dir, c) = layout();
        let locked = c.root().join("locked");
        fs::create_dir(&locked).unwrap();
        fs::write(locked.join("spec.json"), "in").unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        // A process that ignores permissions (root) reads it anyway, so there is nothing to see.
        let bypassed = fs::metadata(locked.join("spec.json")).is_ok();
        let got = c.read_file(Path::new("locked/spec.json"), FileAccess::Collection);
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        if bypassed {
            return;
        }
        let Err(FileReadError::Io(e)) = &got else {
            panic!("{got:?}");
        };
        assert_eq!(e.kind(), std::io::ErrorKind::PermissionDenied, "{e}");
    }

    #[test]
    fn an_absolute_path_under_a_linked_root_is_read() {
        let (dir, _) = layout();
        std::os::unix::fs::symlink(dir.path().join("col"), dir.path().join("alias")).unwrap();
        let c = Collection::open(dir.path().join("alias")).expect("opens");
        let real = fs::canonicalize(dir.path().join("col/spec.json")).unwrap();
        let got = c.read_file(&real, FileAccess::Collection);
        assert_eq!(got.expect("read"), b"in");
    }

    #[test]
    fn a_named_pipe_is_refused_without_waiting_under_either_access() {
        let (_dir, c) = layout();
        let pipe = c.root().join("spec.fifo");
        assert!(
            Command::new("mkfifo")
                .arg(&pipe)
                .status()
                .unwrap()
                .success()
        );
        for access in [FileAccess::Collection, FileAccess::Anywhere] {
            let c = Collection::open(c.root()).expect("opens");
            let got = finishes(&pipe, move || {
                c.read_file(Path::new("spec.fifo"), access).map(drop)
            });
            assert!(
                matches!(got, Err(FileReadError::Io(_))),
                "{access:?}: {got:?}"
            );
        }
    }

    #[test]
    fn a_device_is_refused_under_anywhere_access() {
        let (_dir, c) = layout();
        let got = c.read_file(Path::new("/dev/null"), FileAccess::Anywhere);
        assert!(matches!(got, Err(FileReadError::Io(_))), "{got:?}");
    }
}

// Windows opens a reserved device name in any folder as the device, so a collection naming one
// must fail rather than read the device.
#[cfg(windows)]
#[test]
fn windows_reserved_device_names_are_refused() {
    let (_dir, c) = layout();
    fs::create_dir(c.root().join("sub")).unwrap();
    for given in [
        "NUL",
        "nul.txt",
        "COM1",
        "con.json",
        "sub/LPT1",
        "sub/aux.txt",
    ] {
        let got = c.read_file(Path::new(given), FileAccess::Collection);
        assert!(matches!(got, Err(FileReadError::Io(_))), "{given}: {got:?}");
    }
}
