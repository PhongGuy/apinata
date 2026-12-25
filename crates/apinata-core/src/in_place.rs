//! Tells an entry on disk from another one that has its name, or that a link leads to.

use std::ffi::OsStr;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::Path;

#[cfg(test)]
mod tests;

/// Whether `to` is free for `from`: nothing is there, or it is the same entry under another
/// spelling, as in a case-only rename. A link at `to` takes it, whatever it leads to.
pub(crate) fn is_free(from: &Path, to: &Path) -> io::Result<bool> {
    if from == to {
        return Ok(true);
    }
    match fs::symlink_metadata(to) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(true),
        Err(e) => Err(e),
        // A hard link is the same file too, but then the folder lists `to` itself.
        Ok(_) => Ok(same_entry(from, to) && !is_listed(to)),
    }
}

/// Whether the folder of `path` lists that exact name; true when it can't be read, so that the
/// name counts as taken.
fn is_listed(path: &Path) -> bool {
    let name = path.file_name().unwrap_or(OsStr::new(""));
    let Some(entries) = path.parent().and_then(|dir| fs::read_dir(dir).ok()) else {
        return true;
    };
    entries
        .into_iter()
        .any(|entry| entry.map_or(true, |entry| entry.file_name() == name))
}

/// Whether both paths reach one file or folder, asked of the entries themselves and never of
/// what a link leads to; false when that can't be told.
#[cfg(unix)]
fn same_entry(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    let id = |path| fs::symlink_metadata(path).map(|meta| (meta.dev(), meta.ino()));
    matches!((id(a), id(b)), (Ok(a), Ok(b)) if a == b)
}

/// Whether both paths are one name in one folder but for its case, the only two spellings of an
/// entry that Windows has.
#[cfg(any(windows, test))]
fn differ_in_case(a: &Path, b: &Path) -> bool {
    let lower = |path: &Path| Some(path.file_name()?.to_str()?.to_lowercase());
    a.parent() == b.parent() && lower(a).is_some_and(|a| lower(b) == Some(a))
}

/// Whether both paths reach one file or folder, asked of the entries themselves and never of
/// what a link leads to; false when that can't be told.
#[cfg(windows)]
fn same_entry(a: &Path, b: &Path) -> bool {
    use std::os::windows::fs::OpenOptionsExt as _;
    // A drive may give no numbers, or one number twice, so they never decide alone.
    if !differ_in_case(a, b) {
        return false;
    }
    /// Opens a folder too.
    const BACKUP_SEMANTICS: u32 = 0x0200_0000;
    /// Opens a link or a junction itself.
    const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    // Asking for no access opens a file that another program holds as well.
    let handle = |path| {
        let file = fs::OpenOptions::new()
            .access_mode(0)
            .custom_flags(BACKUP_SEMANTICS | OPEN_REPARSE_POINT)
            .open(path)?;
        same_file::Handle::from_file(file)
    };
    // Both stay open while they are compared, since a number is only then sure to be unique.
    matches!((handle(a), handle(b)), (Ok(a), Ok(b)) if a == b)
}
