//! A trash for tests: items move into its own temporary directory, so the platform's trash is
//! never touched.
#![allow(dead_code)]

use apinata_core::{Trash, TrashError, TrashHandle};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use tempfile::TempDir;

#[derive(Debug)]
pub struct FakeTrash {
    dir: TempDir,
    count: Mutex<u32>,
    usable: bool,
    restores: bool,
    refuses: Option<&'static str>,
    /// The file names this trash can never hold, and why.
    cannot_hold: Mutex<(&'static [&'static str], &'static str)>,
}

impl FakeTrash {
    pub fn new() -> FakeTrash {
        FakeTrash {
            dir: tempfile::tempdir().expect("tempdir"),
            count: Mutex::new(0),
            usable: true,
            restores: true,
            refuses: None,
            cannot_hold: Mutex::new((&[], "")),
        }
    }

    /// A trash that takes every item except those named in `names`, which it can never hold
    /// because of `why`, as the Recycle Bin on a network share.
    pub fn cannot_hold(names: &'static [&'static str], why: &'static str) -> FakeTrash {
        let bin = FakeTrash::new();
        bin.set_cannot_hold(names, why);
        bin
    }

    /// From now on, refuses items with these file names as ones it can never hold.
    pub fn set_cannot_hold(&self, names: &'static [&'static str], why: &'static str) {
        *self.cannot_hold.lock().unwrap() = (names, why);
    }

    /// A trash that looks usable but refuses every item with `why`.
    pub fn refusing(why: &'static str) -> FakeTrash {
        FakeTrash {
            refuses: Some(why),
            ..FakeTrash::new()
        }
    }

    /// A trash that takes items but, like a platform without restore, never gives one back.
    pub fn no_restore() -> FakeTrash {
        FakeTrash {
            restores: false,
            ..FakeTrash::new()
        }
    }

    /// A trash that reports itself unavailable and refuses every item.
    pub fn broken() -> FakeTrash {
        FakeTrash {
            usable: false,
            ..FakeTrash::new()
        }
    }

    /// How many items the trash holds.
    pub fn len(&self) -> usize {
        fs::read_dir(self.dir.path()).expect("read").count()
    }

    /// Where the `n`th trashed item (from 1) sits.
    pub fn stash(&self, n: u32) -> PathBuf {
        self.dir.path().join(format!("item{n}"))
    }
}

impl Trash for FakeTrash {
    fn available(&self) -> bool {
        self.usable
    }

    fn trash(&self, path: &Path) -> Result<TrashHandle, TrashError> {
        if !self.usable {
            return Err(TrashError::Unavailable("no trash here".into()));
        }
        if let Some(why) = self.refuses {
            return Err(TrashError::Refused(why.into()));
        }
        let (names, why) = *self.cannot_hold.lock().unwrap();
        if path
            .file_name()
            .is_some_and(|n| names.iter().any(|name| n == *name))
        {
            return Err(TrashError::CannotHold(why.into()));
        }
        let mut count = self.count.lock().expect("lock");
        *count += 1;
        let id = OsString::from(format!("item{count}"));
        fs::rename(path, self.dir.path().join(&id))
            .map_err(|e| TrashError::Failed(e.to_string()))?;
        Ok(TrashHandle::new(path.to_path_buf(), id))
    }

    fn restore(&self, handle: &TrashHandle) -> Result<(), TrashError> {
        if !self.restores {
            return Err(TrashError::RestoreUnsupported);
        }
        let stash = self.dir.path().join(handle.id());
        if !stash.exists() {
            return Err(TrashError::Missing);
        }
        fs::rename(stash, handle.original()).map_err(|e| TrashError::Failed(e.to_string()))
    }
}
