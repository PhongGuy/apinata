//! Which files a collection may name, and the one reader every such file goes through.

use std::io;
use std::path::{Component, Path, PathBuf};

use crate::document::open_regular;

/// Where the files a collection names (body files, multipart parts, key files and client
/// certificates) may be read from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum FileAccess {
    /// Only beneath the collection root: absolute paths, `..` above the root and links that
    /// leave it are refused.
    #[default]
    Collection,
    /// Anywhere the process can read; relative paths are joined to the collection root.
    Anywhere,
}

/// Whether `given` is absolute (a drive, UNC or root prefix included) or has a `..` that climbs
/// above the root it is joined to. Purely lexical: it never touches the disk.
pub(crate) fn escapes_root(given: &Path) -> bool {
    let mut depth = 0usize;
    for part in given.components() {
        match part {
            Component::Normal(_) => depth += 1,
            Component::CurDir => {}
            Component::ParentDir if depth > 0 => depth -= 1,
            _ => return true,
        }
    }
    false
}

/// Why a collection file was not read.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum FileReadError {
    /// The path leaves the collection root, so nothing was opened.
    #[error("it is outside the collection")]
    Outside,
    /// The file could not be read; a pipe, socket or device is `NotFound`.
    #[error(transparent)]
    Io(io::Error),
}

/// A collection root and the access its files are read under.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FileScope {
    root: PathBuf,
    access: FileAccess,
}

impl FileScope {
    pub(crate) fn new(root: impl Into<PathBuf>, access: FileAccess) -> FileScope {
        FileScope {
            root: root.into(),
            access,
        }
    }

    /// The same root read under `access`.
    pub(crate) fn with_access(&self, access: FileAccess) -> FileScope {
        FileScope::new(self.root.clone(), access)
    }

    /// Whether `given` passes the lexical check; links are judged only when it is opened.
    pub(crate) fn admits(&self, given: &Path) -> bool {
        self.access == FileAccess::Anywhere || !escapes_root(given)
    }

    /// Whether `given` names something a read could find, judged by the same lookup beneath the
    /// root as a read, so a link leading out is [`FileReadError::Outside`]. Only metadata is read.
    pub(crate) fn probe(&self, given: &Path) -> Result<(), FileReadError> {
        if self.access == FileAccess::Anywhere {
            return std::fs::metadata(self.root.join(given))
                .map(drop)
                .map_err(FileReadError::Io);
        }
        if escapes_root(given) {
            return Err(FileReadError::Outside);
        }
        self.root_dir()?
            .metadata(or_root(given))
            .map(drop)
            .map_err(refusal)
    }

    /// The bytes of the regular file `given` names, relative to the root.
    pub(crate) fn read(&self, given: &Path) -> Result<Vec<u8>, FileReadError> {
        self.read_as(given, Kind::Regular, u64::MAX)
    }

    /// [`FileScope::read`] stopping after `max` bytes, so a caller seeing exactly `max` knows
    /// the file may be longer.
    pub(crate) fn read_limited(&self, given: &Path, max: u64) -> Result<Vec<u8>, FileReadError> {
        self.read_as(given, Kind::Regular, max)
    }

    /// `path` relative to the root: a relative path as it is, an absolute one when it lies under
    /// the root as given or as resolved (a recorded path that climbs is joined to the resolved
    /// root), else `None`.
    pub(crate) fn relative<'a>(&self, path: &'a Path) -> Option<&'a Path> {
        if !path.is_absolute() {
            return Some(path);
        }
        path.strip_prefix(&self.root).ok().or_else(|| {
            let real = std::fs::canonicalize(&self.root).ok()?;
            path.strip_prefix(real).ok()
        })
    }

    fn read_as(&self, given: &Path, kind: Kind, max: u64) -> Result<Vec<u8>, FileReadError> {
        let joined = self.root.join(given);
        if self.access == FileAccess::Anywhere {
            let read = match kind {
                Kind::Regular => open_regular(&joined).and_then(|file| read_up_to(file, max)),
                Kind::Body => std::fs::read(&joined),
            };
            return read.map_err(FileReadError::Io);
        }
        if escapes_root(given) {
            return Err(FileReadError::Outside);
        }
        // The first look resolves beneath the root like the open, so a link out is refused before
        // its target is examined. A body may stream from a named pipe, opened so it waits for a
        // writer; any other special file is never opened, since opening some devices acts.
        let dir = self.root_dir()?;
        let seen = dir.metadata(or_root(given)).map_err(refusal)?.file_type();
        let pipe = kind == Kind::Body && is_fifo_seen(seen);
        if !pipe && !seen.is_file() && !seen.is_dir() {
            return Err(not_regular());
        }
        // The opened handle decides, since the file may have been swapped since the look.
        let file = open_beneath(&dir, given, !pipe).map_err(refusal)?;
        let opened = file.metadata().map_err(FileReadError::Io)?.file_type();
        if !opened.is_file() && !opened.is_dir() && !(pipe && is_fifo_type(opened)) {
            return Err(not_regular());
        }
        read_up_to(file, max).map_err(FileReadError::Io)
    }

    /// [`FileScope::read`] on a blocking thread.
    pub(crate) fn read_async(&self, given: &Path) -> ReadTask {
        self.spawn_read(Some(given.to_path_buf()), Kind::Regular)
    }

    /// A body file at `joined`, a path already joined to the root, read on a blocking thread; a
    /// named pipe is read too. Under [`FileAccess::Collection`] the caller has checked the path
    /// as written with `admits`.
    pub(crate) fn read_body_async(&self, joined: &Path) -> ReadTask {
        let given = match joined.strip_prefix(&self.root) {
            Ok(rel) => Some(rel.to_path_buf()),
            Err(_) if self.access == FileAccess::Anywhere => Some(joined.to_path_buf()),
            Err(_) => None,
        };
        self.spawn_read(given, Kind::Body)
    }

    /// Starts reading `given` at once; `None` is a path already known to leave the root.
    fn spawn_read(&self, given: Option<PathBuf>, kind: Kind) -> ReadTask {
        let scope = self.clone();
        ReadTask(given.map(|given| {
            tokio::task::spawn_blocking(move || scope.read_as(&given, kind, u64::MAX))
        }))
    }

    /// The root opened as the directory every lookup beneath it starts from.
    fn root_dir(&self) -> Result<cap_std::fs::Dir, FileReadError> {
        cap_std::fs::Dir::open_ambient_dir(&self.root, cap_std::ambient_authority())
            .map_err(FileReadError::Io)
    }
}

/// A failed lookup beneath the root as the caller sees it: the lookup's own refusal of a path or
/// link leading out (an absolute link included) is [`FileReadError::Outside`], and anything
/// else, a folder without search permission among them, keeps its real cause.
fn refusal(err: io::Error) -> FileReadError {
    // The escape refusal is the one permission error not raised by the operating system.
    if err.kind() == io::ErrorKind::PermissionDenied && err.raw_os_error().is_none() {
        FileReadError::Outside
    } else {
        FileReadError::Io(err)
    }
}

/// A read running on a blocking thread; `None` refuses a path already known to leave the root.
pub(crate) struct ReadTask(Option<tokio::task::JoinHandle<Result<Vec<u8>, FileReadError>>>);

impl Future for ReadTask {
    type Output = Result<Vec<u8>, FileReadError>;

    fn poll(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Self::Output> {
        match self.0.as_mut() {
            None => std::task::Poll::Ready(Err(FileReadError::Outside)),
            Some(task) => std::pin::Pin::new(task).poll(cx).map(|joined| {
                joined.unwrap_or_else(|e| Err(FileReadError::Io(io::Error::other(e))))
            }),
        }
    }
}

/// What a read accepts besides a regular file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Regular files only, as keys and certificates are read.
    Regular,
    /// A named pipe as well, as a body file may stream from one.
    Body,
}

/// At most `max` bytes of `file`.
fn read_up_to(file: std::fs::File, max: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    io::Read::read_to_end(&mut io::Read::take(file, max), &mut bytes)?;
    Ok(bytes)
}

fn not_regular() -> FileReadError {
    FileReadError::Io(io::Error::new(
        io::ErrorKind::NotFound,
        "not a regular file",
    ))
}

#[cfg(unix)]
fn is_fifo_type(kind: std::fs::FileType) -> bool {
    std::os::unix::fs::FileTypeExt::is_fifo(&kind)
}

#[cfg(not(unix))]
fn is_fifo_type(_: std::fs::FileType) -> bool {
    false
}

/// [`is_fifo_type`] for a type found by a lookup beneath the root.
#[cfg(unix)]
fn is_fifo_seen(kind: cap_std::fs::FileType) -> bool {
    cap_std::fs::FileTypeExt::is_fifo(&kind)
}

#[cfg(not(unix))]
fn is_fifo_seen(_: cap_std::fs::FileType) -> bool {
    false
}

/// `given` opened for reading beneath `dir`, no component (links included) resolving outside
/// it; with `nonblocking` the open never waits on a pipe.
fn open_beneath(
    dir: &cap_std::fs::Dir,
    given: &Path,
    nonblocking: bool,
) -> io::Result<std::fs::File> {
    use cap_std::fs::OpenOptions;
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        let wait = if nonblocking { libc::O_NONBLOCK } else { 0 };
        cap_std::fs::OpenOptionsExt::custom_flags(&mut options, wait | libc::O_NOCTTY);
    }
    #[cfg(not(unix))]
    let _ = nonblocking;
    Ok(dir.open_with(or_root(given), &options)?.into_std())
}

/// `given`, with an empty path naming the root itself as `.`.
fn or_root(given: &Path) -> &Path {
    if given.as_os_str().is_empty() {
        Path::new(".")
    } else {
        given
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absolute_parent_drive_and_unc_paths_escape_lexically() {
        for inside in ["a.txt", "./a/../b.txt", "a/b/../../c"] {
            assert!(!escapes_root(Path::new(inside)), "{inside}");
        }
        for outside in ["../a", "a/../../b", "/etc/passwd"] {
            assert!(escapes_root(Path::new(outside)), "{outside}");
        }
        #[cfg(windows)]
        for outside in [r"C:\x", r"C:x", r"\x", r"\\server\share\x", r"\\?\C:\x"] {
            assert!(escapes_root(Path::new(outside)), "{outside}");
        }
    }

    #[test]
    fn anywhere_admits_every_path() {
        let scope = FileScope::new("/r", FileAccess::Anywhere);
        assert!(scope.admits(Path::new("../a")));
        assert!(!FileScope::new("/r", FileAccess::Collection).admits(Path::new("../a")));
    }
}
