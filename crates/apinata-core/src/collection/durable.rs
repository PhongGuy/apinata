//! Putting what was written on the disk itself, so that it outlives a power cut.

use std::fs::File;
use std::io::{self, ErrorKind};
use std::path::Path;

/// The disk that a copy is synced to.
pub(super) trait Disk: Sync {
    /// Wait until the content of `file` is on the disk.
    fn sync_file(&self, file: &File) -> io::Result<()>;
    /// Wait until the names in `dir` are on the disk.
    fn sync_dir(&self, dir: &Path) -> io::Result<()>;
}

/// The disk of the operating system. A directory is synced on Unix only.
pub(super) struct SystemDisk;

impl Disk for SystemDisk {
    fn sync_file(&self, file: &File) -> io::Result<()> {
        file.sync_all()
    }

    fn sync_dir(&self, dir: &Path) -> io::Result<()> {
        if cfg!(unix) {
            File::open(dir)?.sync_all()
        } else {
            Ok(())
        }
    }
}

/// `result` of a sync, where a file system that says it cannot sync counts as done: a file there
/// is as safe as it can be made.
pub(super) fn synced(result: io::Result<()>) -> io::Result<()> {
    match result {
        Err(e) if cannot_sync(&e) => Ok(()),
        result => result,
    }
}

fn cannot_sync(e: &io::Error) -> bool {
    if matches!(e.kind(), ErrorKind::Unsupported | ErrorKind::InvalidInput) {
        return true;
    }
    match e.raw_os_error() {
        // ERROR_INVALID_FUNCTION and ERROR_NOT_SUPPORTED.
        Some(1 | 50) => cfg!(windows),
        // ENOTTY, for a control call the file system does not know.
        Some(25) => cfg!(target_os = "macos"),
        _ => false,
    }
}
