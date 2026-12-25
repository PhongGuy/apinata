//! Replacing a file through a finished temporary one, also while another program has it open.

use apinata_core::replace_file;
use std::fs;
use std::path::Path;
use tempfile::TempDir;

fn names(dir: &Path) -> Vec<String> {
    fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect()
}

#[test]
fn replacing_creates_the_folder_and_leaves_only_the_file() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("a/b/t.json");
    replace_file(&file, b"old").unwrap();
    replace_file(&file, b"new").unwrap();
    assert_eq!(fs::read(&file).unwrap(), b"new");
    assert_eq!(names(file.parent().unwrap()), ["t.json"]);
}

// The app keeps secrets in files written this way, so a wider old file must not widen the new one.
#[cfg(unix)]
#[test]
fn a_replaced_file_is_private_and_a_link_to_it_is_replaced() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = TempDir::new().unwrap();
    let mode = |p: &Path| fs::symlink_metadata(p).unwrap().permissions().mode() & 0o777;
    let file = dir.path().join("t.json");
    fs::write(&file, "old").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    replace_file(&file, b"new").unwrap();
    assert_eq!(mode(&file), 0o600);

    let link = dir.path().join("link.json");
    std::os::unix::fs::symlink(&file, &link).unwrap();
    replace_file(&link, b"other").unwrap();
    assert!(fs::symlink_metadata(&link).unwrap().is_file());
    assert_eq!(fs::read(&file).unwrap(), b"new");
}

#[cfg(windows)]
mod held {
    use super::*;
    use std::fs::File;
    use std::os::windows::fs::OpenOptionsExt as _;
    use std::time::{Duration, Instant};

    /// Opens `path` for reading without letting others delete or replace it, as a scanner may.
    fn hold(path: &Path) -> File {
        const SHARE_READ_AND_WRITE: u32 = 3;
        File::options()
            .read(true)
            .share_mode(SHARE_READ_AND_WRITE)
            .open(path)
            .unwrap()
    }

    #[test]
    fn a_file_open_for_reading_is_replaced() {
        let dir = TempDir::new().unwrap();
        let file = dir.path().join("t.json");
        fs::write(&file, "old").unwrap();
        let reader = File::open(&file).unwrap();
        replace_file(&file, b"new").unwrap();
        drop(reader);
        assert_eq!(fs::read(&file).unwrap(), b"new");
        assert_eq!(names(dir.path()), ["t.json"]);
    }

    #[test]
    fn the_trust_file_and_an_export_are_replaced_while_open() {
        use apinata_core::{TrustStore, export};
        let state = TempDir::new().unwrap();
        let collection = TempDir::new().unwrap();
        let hosts = state.path().join("trusted-hosts.json");
        TrustStore::update(&hosts, |s| s.deny(collection.path(), "a.example")).unwrap();
        let reader = File::open(&hosts).unwrap();
        TrustStore::update(&hosts, |s| s.deny(collection.path(), "b.example")).unwrap();
        drop(reader);
        let back = TrustStore::load(&hosts).unwrap();
        assert_eq!(back.denied(collection.path()).len(), 2);

        let exported = state.path().join("c.json");
        fs::write(&exported, "old").unwrap();
        let reader = File::open(&exported).unwrap();
        export::write_atomic(&exported, b"new").unwrap();
        drop(reader);
        assert_eq!(fs::read(&exported).unwrap(), b"new");
    }

    #[test]
    fn a_lasting_holder_ends_in_an_error_and_keeps_the_old_file() {
        let dir = TempDir::new().unwrap();
        let file = dir.path().join("t.json");
        fs::write(&file, "old").unwrap();
        let holder = hold(&file);
        let started = Instant::now();
        let error = replace_file(&file, b"new").unwrap_err();
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "waited too long"
        );
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        drop(holder);
        assert_eq!(fs::read(&file).unwrap(), b"old");
        assert_eq!(names(dir.path()), ["t.json"]);
    }
}
