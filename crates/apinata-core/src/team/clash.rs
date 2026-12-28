//! Settling a clash that a pull left open, on the file of that exact name or not at all.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::ConflictCopies;
use crate::file_replace::{Fingerprint, NewFile, write_replacing};
use crate::in_place::{FileAt, Refusal, file_at};
use crate::trash::{Trash, TrashError};

/// Why a clash was not settled. The saved side or the mark is still kept.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ClashError {
    /// Its folder, or one above that, lists another spelling of the name.
    #[error("its name or a folder's name is spelled differently on disk now")]
    Renamed,
    /// The file or a folder above it is a link, which is never followed.
    #[error("it or a folder above it is a link")]
    Linked,
    /// A folder is in the place of the file, or a file in the place of a folder.
    #[error("something else is in the place of the file or a folder above it")]
    NotAFile,
    /// Windows would reach another file by this path.
    #[error(
        "a name in its path has a backslash or a colon in it, or ends in a dot or a space, which \
         Windows reads as another path"
    )]
    UnsafeName,
    /// The trash did not take the file, which is still there.
    #[error("{why}")]
    TrashCannotHold {
        /// What the trash said.
        why: String,
    },
    /// The trash failed, and the file may be gone.
    #[error("{message}")]
    Trash {
        /// What the trash said.
        message: String,
    },
    /// Reading or writing failed.
    #[error("{path}: {source}", path = path.display())]
    Io {
        /// The file or folder it failed on.
        path: PathBuf,
        /// What the system said.
        source: io::Error,
    },
}

impl From<Refusal> for ClashError {
    fn from(refusal: Refusal) -> ClashError {
        match refusal {
            // The lookup never answers these two; if it did, the file would not be the one meant.
            Refusal::Changed | Refusal::TargetChanged { .. } => ClashError::Renamed,
            Refusal::UnsafeName => ClashError::UnsafeName,
            Refusal::Io { path, source } => ClashError::Io { path, source },
        }
    }
}

impl From<TrashError> for ClashError {
    fn from(error: TrashError) -> ClashError {
        match error {
            TrashError::CannotHold(why) | TrashError::Refused(why) => {
                ClashError::TrashCannotHold { why }
            }
            TrashError::Unavailable(_) => ClashError::TrashCannotHold {
                why: error.to_string(),
            },
            _ => ClashError::Trash {
                message: error.to_string(),
            },
        }
    }
}

impl ConflictCopies {
    /// Deletes the file at `rel` below `root` into `bin`, or for good without one, then forgets
    /// the local delete kept for it. A file that is gone only loses that mark, and one without a
    /// mark is not deleted. On any error the mark stays, and a trash that does not take the file
    /// never leads to a permanent delete.
    pub fn delete_again(
        &self,
        root: &Path,
        rel: &str,
        bin: Option<&dyn Trash>,
    ) -> Result<(), ClashError> {
        if self.is_there(root, rel)? {
            // Without the mark this answers a clash that is no longer open. The disk looks it up,
            // since a folder of the marks can keep its old spelling after a rename.
            let mark = self.marks_dir().join(rel);
            let meta = fs::symlink_metadata(&mark).map_err(|source| io_at(&mark, source))?;
            if !meta.is_file() {
                return Err(io_at(&mark, io::ErrorKind::NotFound.into()));
            }
            let path = root.join(rel);
            match bin {
                Some(bin) => drop(bin.trash(&path)?),
                None => fs::remove_file(&path).map_err(|source| io_at(&path, source))?,
            }
        }
        self.forget_deleted(rel)
            .map_err(|source| io_at(&self.marks_dir().join(rel), source))
    }

    /// Puts the copy at `rel` in place under `root`, making missing folders, then drops it. Only
    /// the file of that exact name is replaced, in one step. On any error the copy stays.
    pub fn use_mine(&self, root: &Path, rel: &str) -> Result<(), ClashError> {
        let mine = self
            .read(rel)
            .map_err(|source| io_at(&self.dir().join(rel), source))?;
        let file = root.join(rel);
        // Taken before the check, so a change after it stops a rename that has to wait.
        let seen = Fingerprint::of(&file);
        self.is_there(root, rel)?;
        if let Some(parent) = file.parent() {
            fs::create_dir_all(parent).map_err(|source| io_at(parent, source))?;
        }
        write_replacing(&file, &mine, seen, NewFile::Shared)
            .map_err(|source| io_at(&file, source))?;
        self.remove(rel)
            .map_err(|source| io_at(&self.dir().join(rel), source))
    }

    /// Whether the file at `rel` below `root` is there under that exact name. False when it is
    /// missing; anything else in its place is an error.
    fn is_there(&self, root: &Path, rel: &str) -> Result<bool, ClashError> {
        // Refuses a path that could leave the root.
        self.path_of(rel)
            .map_err(|source| io_at(Path::new(rel), source))?;
        // Below a root that is gone every file looks deleted, which says nothing about the clash.
        fs::read_dir(root).map_err(|source| io_at(root, source))?;
        match file_at(root, rel)? {
            FileAt::Missing => Ok(false),
            FileAt::File => Ok(true),
            FileAt::Renamed => Err(ClashError::Renamed),
            FileAt::Linked => Err(ClashError::Linked),
            FileAt::NotAFile => Err(ClashError::NotAFile),
        }
    }
}

fn io_at(path: &Path, source: io::Error) -> ClashError {
    ClashError::Io {
        path: path.to_path_buf(),
        source,
    }
}
