//! Nofollow file access beneath a collection root.

use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::UNIX_EPOCH;

use cap_fs_ext::{DirExt, FollowSymlinks, OpenOptionsFollowExt};
use cap_std::fs::{Dir, Metadata, OpenOptions};

use super::fs_rules::relative_path;

/// The most bytes one call may read or write.
pub(crate) const MAX_FS_BYTES: u64 = 10 * 1024 * 1024;

/// What a scope may do: only read, or also write beneath one folder.
pub(crate) enum Access {
    Read,
    /// The write folder, relative to the root and already checked.
    Write(PathBuf),
}

/// Which kind of refusal an error records, when it is one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Refused {
    Path,
    ReadOnly,
    Limit,
    Secret,
}

/// A Node-shaped file error: `code` like `ENOENT`, the full message, and the refusal it records.
#[derive(Debug)]
pub(crate) struct FsError {
    pub(crate) code: &'static str,
    pub(crate) message: String,
    pub(crate) refused: Option<Refused>,
}

/// A check an append runs on the file's current bytes and the data before writing, whose
/// error refuses it.
pub(crate) type AppendCheck<'a> = dyn Fn(&[u8], &[u8]) -> Result<(), FsError> + 'a;

/// What `stat` reports about a file or folder.
#[derive(Debug)]
pub(crate) struct FsStat {
    pub(crate) size: u64,
    pub(crate) mtime_ms: f64,
    pub(crate) is_file: bool,
    pub(crate) is_dir: bool,
}

const SYMLINK_REASON: &str = "symbolic links are not followed";
const REGULAR_REASON: &str = "only regular files can be read";
const REGULAR_WRITE_REASON: &str = "only regular files can be written";
const FOLDER_REASON: &str = "it is a folder";
const RENAME_DIR_REASON: &str = "directories cannot be renamed";

impl FsError {
    pub(crate) fn natural(code: &'static str, syscall: &str, rel: &str) -> Self {
        Self {
            code,
            message: format!("{code}: {}, {syscall} '{rel}'", text(code)),
            refused: None,
        }
    }

    fn path_refusal(syscall: &str, rel: &str, reason: &str) -> Self {
        let mut e = Self::natural("EACCES", syscall, rel);
        e.message.push_str(&format!(" ({reason})"));
        e.refused = Some(Refused::Path);
        e
    }

    /// A write refused by where it lands or what is on the way there.
    fn write_refusal(rel: &str, reason: &str) -> Self {
        Self {
            code: "EACCES",
            message: format!("writing {rel} is refused: {reason}"),
            refused: Some(Refused::Path),
        }
    }

    /// A write refused because its data holds, or may hold, a secret value.
    pub(crate) fn secret_refusal(rel: &str, reason: &str) -> Self {
        Self {
            code: "EACCES",
            message: format!("writing {rel} is refused: {reason}"),
            refused: Some(Refused::Secret),
        }
    }

    fn limit(syscall: &str, rel: &str) -> Self {
        let mut e = Self::natural("EFBIG", syscall, rel);
        e.message.push_str(" (the limit is 10 MiB)");
        e.refused = Some(Refused::Limit);
        e
    }

    /// Node's two-path form for a natural `rename` error; refusals keep their own wording.
    fn renaming(mut self, from: &str, to: &str) -> Self {
        if self.refused.is_none() {
            self.message = format!(
                "{}: {}, rename '{from}' -> '{to}'",
                self.code,
                text(self.code)
            );
        }
        self
    }

    fn io(err: &io::Error, syscall: &str, rel: &str) -> Self {
        let code = match err.kind() {
            ErrorKind::NotFound => "ENOENT",
            ErrorKind::IsADirectory => "EISDIR",
            ErrorKind::NotADirectory => "ENOTDIR",
            ErrorKind::AlreadyExists => "EEXIST",
            ErrorKind::ReadOnlyFilesystem => "EROFS",
            ErrorKind::PermissionDenied => "EACCES",
            ErrorKind::FileTooLarge => "EFBIG",
            _ => "EIO",
        };
        Self::natural(code, syscall, rel)
    }
}

/// Node's wording for each error code.
fn text(code: &str) -> &'static str {
    match code {
        "ENOENT" => "no such file or directory",
        "EISDIR" => "illegal operation on a directory",
        "ENOTDIR" => "not a directory",
        "EEXIST" => "file already exists",
        "EROFS" => "read-only file system",
        "EACCES" => "permission denied",
        "EFBIG" => "file too large",
        _ => "i/o error",
    }
}

/// A normalised relative path as scripts see it: `/` separators, `.` for the root.
fn display(rel: &Path) -> String {
    let names: Vec<_> = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect();
    if names.is_empty() {
        ".".to_owned()
    } else {
        names.join("/")
    }
}

/// A checked path: the folder holding the last name (open, nofollow all the way down), that
/// name (`None` for the root itself), and the path as messages print it.
struct Target {
    parent: Dir,
    name: Option<PathBuf>,
    rel: String,
}

/// File access confined to a root folder that never follows a symbolic link beneath it.
pub(crate) struct FsScope {
    root: Dir,
    root_path: PathBuf,
    access: Access,
}

impl FsScope {
    /// Opens `root` (which may itself be a link, since the root is trusted) for `access`.
    pub(crate) fn open(root: &Path, access: Access) -> io::Result<FsScope> {
        let dir = Dir::open_ambient_dir(root, cap_std::ambient_authority())?;
        Ok(FsScope {
            root: dir,
            root_path: root.to_path_buf(),
            access,
        })
    }

    /// The whole file at `given`, refused when it is larger than the cap.
    pub(crate) fn read(&self, given: &str) -> Result<Vec<u8>, FsError> {
        let syscall = "open";
        let t = self.target(given, syscall)?;
        let Some(name) = &t.name else {
            return Err(FsError::natural("EISDIR", syscall, &t.rel));
        };
        let meta = self.last_meta(&t, name, syscall)?;
        if meta.is_dir() {
            return Err(FsError::natural("EISDIR", syscall, &t.rel));
        }
        read_capped(&t.parent, name, syscall, &t.rel, REGULAR_REASON)
    }

    /// Replaces the file at `given` with `data`, through a temp file renamed over the name.
    pub(crate) fn write(&self, given: &str, data: &[u8]) -> Result<(), FsError> {
        let w = self.write_target(given, "open")?;
        if data.len() as u64 > MAX_FS_BYTES {
            return Err(FsError::limit("open", &w.target.rel));
        }
        w.replace(data)
    }

    /// Checks a write or append at `given` as either call would, touching nothing, and
    /// returns the path as messages print it.
    pub(crate) fn check_write(&self, given: &str) -> Result<String, FsError> {
        self.write_target(given, "open").map(|w| w.target.rel)
    }

    /// The refusal of a write at `given` whose data is already known to exceed the cap: a
    /// path, read-only or location refusal when one applies, else the cap's own.
    pub(crate) fn refuse_oversize(&self, given: &str) -> FsError {
        match self.write_target(given, "open") {
            Ok(w) => FsError::limit("open", &w.target.rel),
            Err(e) => e,
        }
    }

    /// Adds `data` to the end of the file at `given`, creating it when missing; the joined
    /// bytes replace the file atomically, like `write`. `check` sees the file's current bytes
    /// and `data` before anything is written, and its error refuses the append.
    pub(crate) fn append(
        &self,
        given: &str,
        data: &[u8],
        check: &AppendCheck<'_>,
    ) -> Result<(), FsError> {
        let syscall = "open";
        let w = self.write_target(given, syscall)?;
        let mut bytes = match &w.old {
            Some(_) => read_capped(
                &w.target.parent,
                &w.name,
                syscall,
                &w.target.rel,
                REGULAR_WRITE_REASON,
            )?,
            None => Vec::new(),
        };
        if (bytes.len() + data.len()) as u64 > MAX_FS_BYTES {
            return Err(FsError::limit(syscall, &w.target.rel));
        }
        check(&bytes, data)?;
        bytes.extend_from_slice(data);
        w.replace(&bytes)
    }

    /// `given` as messages print it, normalised when the path rules can read it, touching
    /// nothing and checking nothing.
    pub(crate) fn shown(&self, given: &str) -> String {
        relative_path(&self.root_path, given).map_or_else(|_| given.to_owned(), |r| display(&r))
    }

    /// Checks a `mkdir` at `given` against the path rules alone, touching nothing, and returns
    /// the path as messages print it.
    pub(crate) fn check_mkdir(&self, given: &str, recursive: bool) -> Result<String, FsError> {
        self.write_path(given, "mkdir", recursive)
            .map(|(_, shown)| shown)
    }

    /// Checks both paths of a `rename` against the path rules alone, touching nothing, and
    /// returns the destination as messages print it.
    pub(crate) fn check_rename(&self, from: &str, to: &str) -> Result<String, FsError> {
        self.write_path(from, "rename", false)?;
        self.write_path(to, "rename", false).map(|(_, shown)| shown)
    }

    /// Creates the folder at `given`; `recursive` creates missing parents and accepts a folder
    /// already there, including the write folder itself.
    pub(crate) fn mkdir(&self, given: &str, recursive: bool) -> Result<(), FsError> {
        let syscall = "mkdir";
        let (relative, shown) = self.write_path(given, syscall, recursive)?;
        if !recursive {
            let w = self.write_walk(given, syscall, &shown)?;
            return w
                .target
                .parent
                .create_dir(&w.name)
                .map_err(|e| FsError::io(&e, syscall, &shown));
        }
        // Walk one name at a time: an existing name must be a real folder, a missing one is
        // made. A file as the last name is EEXIST, as Node reports it.
        let mut dir = self
            .root
            .try_clone()
            .map_err(|e| FsError::io(&e, syscall, &shown))?;
        let names: Vec<PathBuf> = relative
            .components()
            .map(|c| PathBuf::from(c.as_os_str()))
            .collect();
        for (i, name) in names.iter().enumerate() {
            let opened = match dir.open_dir_nofollow(name) {
                Err(e) if e.kind() == ErrorKind::NotFound => match dir.create_dir(name) {
                    Ok(()) => dir.open_dir_nofollow(name),
                    Err(e) if e.kind() == ErrorKind::AlreadyExists => dir.open_dir_nofollow(name),
                    Err(e) => return Err(FsError::io(&e, syscall, &shown)),
                },
                other => other,
            };
            let last = i + 1 == names.len();
            dir = opened.map_err(|e| match classify(&dir, name, &e, true, syscall, &shown) {
                FsError {
                    refused: Some(Refused::Path),
                    ..
                } => FsError::write_refusal(&shown, SYMLINK_REASON),
                FsError {
                    code: "ENOTDIR", ..
                } if last => FsError::natural("EEXIST", syscall, &shown),
                other => other,
            })?;
        }
        Ok(())
    }

    /// Removes the file at `given`; a folder is `EISDIR` and a link is refused.
    pub(crate) fn unlink(&self, given: &str) -> Result<(), FsError> {
        let syscall = "unlink";
        let (_, shown) = self.write_path(given, syscall, false)?;
        let w = self.write_walk(given, syscall, &shown)?;
        // Decided here rather than by the OS, which answers a folder with EPERM on macOS.
        match &w.old {
            None => Err(FsError::natural("ENOENT", syscall, &shown)),
            Some(m) if m.is_dir() => Err(FsError::natural("EISDIR", syscall, &shown)),
            Some(_) => w
                .target
                .parent
                .remove_file(&w.name)
                .map_err(|e| FsError::io(&e, syscall, &shown)),
        }
    }

    /// Moves the file at `from` to `to`, both inside the write folder; folders are refused.
    pub(crate) fn rename(&self, from: &str, to: &str) -> Result<(), FsError> {
        let syscall = "rename";
        let (_, from_shown) = self.write_path(from, syscall, false)?;
        let (_, to_shown) = self.write_path(to, syscall, false)?;
        let both = |e: FsError| e.renaming(&from_shown, &to_shown);
        let source = self.write_walk(from, syscall, &from_shown).map_err(both)?;
        match &source.old {
            None => return Err(both(FsError::natural("ENOENT", syscall, &from_shown))),
            Some(m) if m.is_dir() => {
                return Err(FsError::write_refusal(&from_shown, RENAME_DIR_REASON));
            }
            Some(_) => {}
        }
        let dest = self.write_target(to, syscall).map_err(both)?;
        source
            .target
            .parent
            .rename(&source.name, &dest.target.parent, &dest.name)
            .map_err(|e| both(FsError::io(&e, syscall, &to_shown)))
    }

    /// Checks a write-kind call in order: read-only access, the path rules and the write
    /// folder, then the nofollow walk and the last name, which must not be a link or folder.
    fn write_target(&self, given: &str, syscall: &str) -> Result<WriteTarget, FsError> {
        let (_, shown) = self.write_path(given, syscall, false)?;
        let w = self.write_walk(given, syscall, &shown)?;
        if w.old.as_ref().is_some_and(Metadata::is_dir) {
            return Err(FsError::write_refusal(&shown, FOLDER_REASON));
        }
        Ok(w)
    }

    /// The lexical half of a write check: read-only access, the path rules, then the write
    /// folder, which the path must sit strictly beneath unless `folder_itself` allows it.
    /// Returns the relative path and the path as messages print it.
    fn write_path(
        &self,
        given: &str,
        syscall: &str,
        folder_itself: bool,
    ) -> Result<(PathBuf, String), FsError> {
        let relative = relative_path(&self.root_path, given);
        let shown = relative
            .as_deref()
            .map_or_else(|_| given.to_owned(), display);
        let Access::Write(folder) = &self.access else {
            let mut e = FsError::natural("EROFS", syscall, &shown);
            e.refused = Some(Refused::ReadOnly);
            return Err(e);
        };
        let relative = relative.map_err(|r| FsError::write_refusal(&shown, r.reason()))?;
        let at_folder = relative == *folder;
        if !relative.starts_with(folder) || (at_folder && !folder_itself) {
            let reason = format!("it is outside the write folder {}", display(folder));
            return Err(FsError::write_refusal(&shown, &reason));
        }
        Ok((relative, shown))
    }

    /// The on-disk half: the nofollow walk to the parent, then the last name, refused when it
    /// is a link; `old` holds its metadata when something is there.
    fn write_walk(&self, given: &str, syscall: &str, shown: &str) -> Result<WriteTarget, FsError> {
        // Past the lexical rules, the only path refusal the walk can raise is a link.
        let as_write = |e: FsError| match e.refused {
            Some(Refused::Path) => FsError::write_refusal(shown, SYMLINK_REASON),
            _ => e,
        };
        let target = self.target(given, syscall).map_err(as_write)?;
        let Some(name) = target.name.clone() else {
            return Err(FsError::write_refusal(shown, FOLDER_REASON));
        };
        let old = match target.parent.symlink_metadata(&name) {
            Ok(m) if m.file_type().is_symlink() => {
                return Err(FsError::write_refusal(shown, SYMLINK_REASON));
            }
            Ok(m) => Some(m),
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            Err(e) => return Err(FsError::io(&e, syscall, shown)),
        };
        Ok(WriteTarget { target, name, old })
    }

    /// Whether something exists at `given`; a missing name anywhere on the path is `false`,
    /// while a refused path or a link is still an error.
    pub(crate) fn exists(&self, given: &str) -> Result<bool, FsError> {
        match self.stat_as(given, "access") {
            Ok(_) => Ok(true),
            Err(e) if e.refused.is_none() && matches!(e.code, "ENOENT" | "ENOTDIR") => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// The size, modification time and kind of the file or folder at `given`.
    pub(crate) fn stat(&self, given: &str) -> Result<FsStat, FsError> {
        self.stat_as(given, "stat")
    }

    /// The names inside the folder at `given`, sorted, without names starting with a dot.
    pub(crate) fn readdir(&self, given: &str) -> Result<Vec<String>, FsError> {
        let syscall = "scandir";
        let t = self.target(given, syscall)?;
        let dir = match &t.name {
            None => t.parent,
            Some(name) => {
                if !self.last_meta(&t, name, syscall)?.is_dir() {
                    return Err(FsError::natural("ENOTDIR", syscall, &t.rel));
                }
                t.parent
                    .open_dir_nofollow(name)
                    .map_err(|e| classify(&t.parent, name, &e, true, syscall, &t.rel))?
            }
        };
        let mut names = Vec::new();
        for entry in dir
            .entries()
            .map_err(|e| FsError::io(&e, syscall, &t.rel))?
        {
            let entry = entry.map_err(|e| FsError::io(&e, syscall, &t.rel))?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.starts_with('.') {
                names.push(name);
            }
        }
        names.sort();
        Ok(names)
    }

    fn stat_as(&self, given: &str, syscall: &str) -> Result<FsStat, FsError> {
        let t = self.target(given, syscall)?;
        let meta = match &t.name {
            None => t
                .parent
                .dir_metadata()
                .map_err(|e| FsError::io(&e, syscall, &t.rel))?,
            Some(name) => self.last_meta(&t, name, syscall)?,
        };
        let mtime_ms = meta
            .modified()
            .ok()
            .and_then(|m| m.into_std().duration_since(UNIX_EPOCH).ok())
            .map_or(0.0, |d| d.as_secs_f64() * 1000.0);
        Ok(FsStat {
            size: meta.len(),
            mtime_ms,
            is_file: meta.is_file(),
            is_dir: meta.is_dir(),
        })
    }

    /// The last name's own metadata, refusing it when it is a link.
    fn last_meta(&self, t: &Target, name: &Path, syscall: &str) -> Result<Metadata, FsError> {
        let meta = t
            .parent
            .symlink_metadata(name)
            .map_err(|e| FsError::io(&e, syscall, &t.rel))?;
        if meta.file_type().is_symlink() {
            return Err(FsError::path_refusal(syscall, &t.rel, SYMLINK_REASON));
        }
        Ok(meta)
    }

    /// Checks `given` against the path rules, then opens every folder above its last name
    /// one at a time without following links.
    fn target(&self, given: &str, syscall: &str) -> Result<Target, FsError> {
        let relative = relative_path(&self.root_path, given)
            .map_err(|r| FsError::path_refusal(syscall, given, r.reason()))?;
        let rel = display(&relative);
        let mut names: Vec<PathBuf> = relative
            .components()
            .map(|c| PathBuf::from(c.as_os_str()))
            .collect();
        let name = names.pop();
        let mut parent = self
            .root
            .try_clone()
            .map_err(|e| FsError::io(&e, syscall, &rel))?;
        for folder in &names {
            parent = parent
                .open_dir_nofollow(folder)
                .map_err(|e| classify(&parent, folder, &e, true, syscall, &rel))?;
        }
        Ok(Target { parent, name, rel })
    }
}

/// A write target that passed every check: the open parent, the last name, and the old
/// file's metadata when one is there.
struct WriteTarget {
    target: Target,
    name: PathBuf,
    old: Option<Metadata>,
}

/// Makes every temp name unique within the process; the process id covers the rest.
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

impl WriteTarget {
    /// Writes `data` to a fresh dot-named temp file beside the target and renames it over the
    /// name, so readers see the old bytes or the new ones and a hardlink keeps its own copy.
    fn replace(&self, data: &[u8]) -> Result<(), FsError> {
        let syscall = "open";
        let rel = &self.target.rel;
        let parent = &self.target.parent;
        let temp = PathBuf::from(format!(
            ".apinata-{}-{}.tmp",
            std::process::id(),
            TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let mut options = OpenOptions::new();
        options
            .write(true)
            .create_new(true)
            .follow(FollowSymlinks::No);
        #[cfg(unix)]
        cap_std::fs::OpenOptionsExt::mode(&mut options, 0o644);
        let file = parent
            .open_with(&temp, &options)
            .map_err(|e| FsError::io(&e, syscall, rel))?;
        let filled = self.fill(file, data);
        let renamed = filled.and_then(|()| parent.rename(&temp, parent, &self.name));
        renamed.map_err(|e| {
            let _ = parent.remove_file(&temp);
            FsError::io(&e, syscall, rel)
        })
    }

    /// Writes the bytes, carries the old permissions over, and flushes before the rename.
    fn fill(&self, mut file: cap_std::fs::File, data: &[u8]) -> io::Result<()> {
        file.write_all(data)?;
        self.carry_mode(&file)?;
        file.sync_all()
    }

    /// An overwrite keeps the old file's read and write bits but never its execute bits.
    #[cfg(unix)]
    fn carry_mode(&self, file: &cap_std::fs::File) -> io::Result<()> {
        use cap_std::fs::{Permissions, PermissionsExt};
        match &self.old {
            Some(old) => {
                file.set_permissions(Permissions::from_mode(old.permissions().mode() & 0o666))
            }
            None => Ok(()),
        }
    }

    #[cfg(not(unix))]
    fn carry_mode(&self, _file: &cap_std::fs::File) -> io::Result<()> {
        Ok(())
    }
}

/// Reads the regular file `name` in `dir` up to the cap, refusing anything else with the
/// `not_regular` reason by the opened handle's own metadata, so a pipe or device swapped in
/// after a check cannot block the script.
fn read_capped(
    dir: &Dir,
    name: &Path,
    syscall: &str,
    rel: &str,
    not_regular: &str,
) -> Result<Vec<u8>, FsError> {
    let mut options = OpenOptions::new();
    options.read(true).follow(FollowSymlinks::No);
    // Opening a pipe for reading waits for a writer unless the open is non-blocking.
    #[cfg(unix)]
    cap_std::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NONBLOCK | libc::O_NOCTTY);
    let file = dir
        .open_with(name, &options)
        .map_err(|e| classify(dir, name, &e, false, syscall, rel))?;
    let opened = file.metadata().map_err(|e| FsError::io(&e, syscall, rel))?;
    if !opened.is_file() {
        return Err(FsError::path_refusal(syscall, rel, not_regular));
    }
    // Reading one byte past the cap tells a file over it apart from one exactly at it.
    let mut bytes = Vec::new();
    file.take(MAX_FS_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| FsError::io(&e, syscall, rel))?;
    if bytes.len() as u64 > MAX_FS_BYTES {
        return Err(FsError::limit(syscall, rel));
    }
    Ok(bytes)
}

/// Explains a failed open of `name` inside `dir` by what the name itself is: a link is
/// refused, a missing name is `ENOENT`, and a file where a folder was wanted is `ENOTDIR`.
fn classify(
    dir: &Dir,
    name: &Path,
    err: &io::Error,
    want_dir: bool,
    syscall: &str,
    rel: &str,
) -> FsError {
    match dir.symlink_metadata(name) {
        Ok(m) if m.file_type().is_symlink() => FsError::path_refusal(syscall, rel, SYMLINK_REASON),
        Ok(m) if want_dir && !m.is_dir() => FsError::natural("ENOTDIR", syscall, rel),
        Err(e) if e.kind() == ErrorKind::NotFound => FsError::natural("ENOENT", syscall, rel),
        _ => FsError::io(err, syscall, rel),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::Path;
    use tempfile::TempDir;

    fn tree() -> TempDir {
        let d = TempDir::new().unwrap();
        fs::create_dir_all(d.path().join("data/sub")).unwrap();
        fs::create_dir_all(d.path().join(".git")).unwrap();
        fs::write(d.path().join("data/a.json"), "{\"a\":1}").unwrap();
        fs::write(d.path().join("data/.hidden"), "h").unwrap();
        fs::write(d.path().join(".git/config"), "c").unwrap();
        d
    }

    fn reader(d: &TempDir) -> FsScope {
        FsScope::open(d.path(), Access::Read).unwrap()
    }

    #[cfg(unix)]
    fn make_link(target: &Path, link: &Path, _dir: bool) -> std::io::Result<()> {
        std::os::unix::fs::symlink(target, link)
    }

    #[cfg(windows)]
    fn make_link(target: &Path, link: &Path, dir: bool) -> std::io::Result<()> {
        if dir {
            std::os::windows::fs::symlink_dir(target, link)
        } else {
            std::os::windows::fs::symlink_file(target, link)
        }
    }

    #[test]
    fn reads_files_beneath_the_root() {
        let d = tree();
        let s = reader(&d);
        assert_eq!(s.read("data/a.json").unwrap(), b"{\"a\":1}");
        assert_eq!(s.read("data/./sub/../a.json").unwrap(), b"{\"a\":1}");
        assert!(s.exists("data/a.json").unwrap());
        assert!(!s.exists("data/none.json").unwrap());
        let st = s.stat("data/a.json").unwrap();
        assert!(st.is_file && !st.is_dir);
        assert_eq!(st.size, 7);
        assert!(st.mtime_ms > 0.0);
        assert!(s.stat("data").unwrap().is_dir);
        assert_eq!(s.readdir("data").unwrap(), ["a.json", "sub"]);
        assert_eq!(s.readdir("").unwrap(), ["data"]);
    }

    #[test]
    fn natural_errors_carry_node_codes_and_the_relative_path() {
        let d = tree();
        let s = reader(&d);
        let e = s.read("data/none.json").unwrap_err();
        assert_eq!((e.code, e.refused), ("ENOENT", None));
        assert_eq!(
            e.message,
            "ENOENT: no such file or directory, open 'data/none.json'"
        );
        assert_eq!(s.read("data").unwrap_err().code, "EISDIR");
        assert_eq!(s.readdir("data/a.json").unwrap_err().code, "ENOTDIR");
        assert_eq!(s.read("data/a.json/x").unwrap_err().code, "ENOTDIR");
    }

    #[test]
    fn rule_breaking_paths_are_refused_before_anything_opens() {
        let d = tree();
        let s = reader(&d);
        for given in [
            ".git/config",
            "data/.hidden",
            "../x",
            "GIT~1/config",
            "data/a.json.",
            "a:b",
        ] {
            let e = s.read(given).unwrap_err();
            assert_eq!(
                (e.code, e.refused),
                ("EACCES", Some(Refused::Path)),
                "{given}"
            );
        }
        let e = s.read(".git/config").unwrap_err();
        assert_eq!(
            e.message,
            "EACCES: permission denied, open '.git/config' (names starting with a dot are refused)"
        );
    }

    #[test]
    fn a_file_over_the_cap_is_refused_as_a_limit() {
        let d = tree();
        let f = fs::File::create(d.path().join("data/big.bin")).unwrap();
        f.set_len(MAX_FS_BYTES + 1).unwrap();
        let e = reader(&d).read("data/big.bin").unwrap_err();
        assert_eq!((e.code, e.refused), ("EFBIG", Some(Refused::Limit)));
    }

    #[test]
    fn symlinks_are_never_followed() {
        let d = tree();
        let outside = TempDir::new().unwrap();
        fs::write(outside.path().join("secret.txt"), "s").unwrap();
        let links = [
            (d.path().join("data"), d.path().join("dlink"), true),
            (
                d.path().join("data/a.json"),
                d.path().join("data/flink.json"),
                false,
            ),
            (outside.path().to_path_buf(), d.path().join("away"), true),
        ];
        for (target, link, dir) in &links {
            if make_link(target, link, *dir).is_err() {
                eprintln!("skipped: this platform cannot create symlinks here");
                return;
            }
        }
        let s = reader(&d);
        for given in ["dlink/a.json", "data/flink.json", "away/secret.txt"] {
            let e = s.read(given).unwrap_err();
            assert_eq!(
                (e.code, e.refused),
                ("EACCES", Some(Refused::Path)),
                "{given}"
            );
            assert!(
                e.message.contains("symbolic links are not followed"),
                "{}",
                e.message
            );
        }
        assert_eq!(s.stat("data/flink.json").unwrap_err().code, "EACCES");
        assert_eq!(s.readdir("dlink").unwrap_err().code, "EACCES");
        assert_eq!(s.exists("dlink/a.json").unwrap_err().code, "EACCES");
    }

    use std::path::PathBuf;

    // An append check that lets every append through.
    fn ok(_: &[u8], _: &[u8]) -> Result<(), FsError> {
        Ok(())
    }

    fn writer(d: &TempDir) -> FsScope {
        fs::create_dir_all(d.path().join("out")).unwrap();
        FsScope::open(d.path(), Access::Write(PathBuf::from("out"))).unwrap()
    }

    #[test]
    fn writes_and_appends_replace_files_atomically() {
        let d = tree();
        let s = writer(&d);
        s.write("out/a.txt", b"one").unwrap();
        s.append("out/a.txt", b"+two", &ok).unwrap();
        s.append("out/new.txt", b"x", &ok).unwrap();
        s.write("out/a.txt", b"one+two").unwrap();
        assert_eq!(fs::read(d.path().join("out/a.txt")).unwrap(), b"one+two");
        assert_eq!(fs::read(d.path().join("out/new.txt")).unwrap(), b"x");
        let names: Vec<_> = fs::read_dir(d.path().join("out"))
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names.len(), 2, "no temp files left: {names:?}");
        assert_eq!(s.write("out", b"x").unwrap_err().code, "EACCES");
    }

    #[test]
    fn writes_under_read_access_fail_read_only() {
        let d = tree();
        let s = reader(&d);
        let e = s.write("data/n.txt", b"x").unwrap_err();
        assert_eq!((e.code, e.refused), ("EROFS", Some(Refused::ReadOnly)));
        assert_eq!(e.message, "EROFS: read-only file system, open 'data/n.txt'");
        assert_eq!(
            s.append("data/a.json", b"x", &ok).unwrap_err().code,
            "EROFS"
        );
        assert!(!d.path().join("data/n.txt").exists());
        assert_eq!(
            fs::read(d.path().join("data/a.json")).unwrap(),
            b"{\"a\":1}"
        );
    }

    #[test]
    fn writes_outside_the_write_folder_are_refused_by_path() {
        let d = tree();
        let s = writer(&d);
        fs::write(d.path().join("r.yml"), "y").unwrap();
        let cases = [
            s.write("data/a.json", b"x"),
            s.write("out/../r.yml", b"x"),
            s.write("out/../../package.json", b"x"),
            s.write("out/.git/x", b"x"),
            s.append("r.yml", b"x", &ok),
        ];
        for e in cases {
            let e = e.unwrap_err();
            assert_eq!(
                (e.code, e.refused),
                ("EACCES", Some(Refused::Path)),
                "{}",
                e.message
            );
            assert!(e.message.starts_with("writing "), "{}", e.message);
        }
        let e = s.write("out/../r.yml", b"x").unwrap_err();
        assert_eq!(
            e.message,
            "writing r.yml is refused: it is outside the write folder out"
        );
        assert_eq!(fs::read(d.path().join("r.yml")).unwrap(), b"y");
        assert_eq!(
            fs::read(d.path().join("data/a.json")).unwrap(),
            b"{\"a\":1}"
        );
    }

    #[test]
    fn an_oversize_write_leaves_the_original_and_no_temp_file() {
        let d = tree();
        let s = writer(&d);
        s.write("out/a.txt", b"keep").unwrap();
        let big = vec![b'x'; (MAX_FS_BYTES + 1) as usize];
        let e = s.write("out/a.txt", &big).unwrap_err();
        assert_eq!((e.code, e.refused), ("EFBIG", Some(Refused::Limit)));
        let e = s
            .append("out/a.txt", &big[..MAX_FS_BYTES as usize - 1], &ok)
            .unwrap_err();
        assert_eq!(e.code, "EFBIG");
        assert_eq!(fs::read(d.path().join("out/a.txt")).unwrap(), b"keep");
        assert_eq!(fs::read_dir(d.path().join("out")).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn a_hardlinked_target_is_replaced_not_written_through() {
        let d = tree();
        let s = writer(&d);
        fs::hard_link(d.path().join("data/a.json"), d.path().join("out/a.json")).unwrap();
        s.write("out/a.json", b"new").unwrap();
        assert_eq!(fs::read(d.path().join("out/a.json")).unwrap(), b"new");
        assert_eq!(
            fs::read(d.path().join("data/a.json")).unwrap(),
            b"{\"a\":1}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn new_files_take_no_execute_bits_and_overwrites_lose_them() {
        use std::os::unix::fs::PermissionsExt;
        let d = tree();
        let s = writer(&d);
        let mode = |p: &str| fs::metadata(d.path().join(p)).unwrap().permissions().mode() & 0o777;
        s.write("out/new.txt", b"x").unwrap();
        assert_eq!(mode("out/new.txt") & 0o111, 0);
        assert_eq!(mode("out/new.txt") & 0o600, 0o600);
        fs::write(d.path().join("out/run.sh"), "#!/bin/sh").unwrap();
        fs::set_permissions(
            d.path().join("out/run.sh"),
            fs::Permissions::from_mode(0o755),
        )
        .unwrap();
        s.write("out/run.sh", b"echo").unwrap();
        assert_eq!(mode("out/run.sh"), 0o644);
        fs::set_permissions(
            d.path().join("out/run.sh"),
            fs::Permissions::from_mode(0o750),
        )
        .unwrap();
        s.append("out/run.sh", b"!", &ok).unwrap();
        assert_eq!(mode("out/run.sh"), 0o640);
    }

    #[test]
    fn a_symlinked_target_or_parent_is_refused_for_writes() {
        let d = tree();
        let s = writer(&d);
        if make_link(&d.path().join(".git"), &d.path().join("out/logs"), true).is_err()
            || make_link(
                &d.path().join("data/a.json"),
                &d.path().join("out/a.json"),
                false,
            )
            .is_err()
        {
            eprintln!("skipped: this platform cannot create symlinks here");
            return;
        }
        for e in [
            s.write("out/logs/hook", b"x"),
            s.write("out/a.json", b"x"),
            s.append("out/a.json", b"x", &ok),
        ] {
            let e = e.unwrap_err();
            assert_eq!(
                (e.code, e.refused),
                ("EACCES", Some(Refused::Path)),
                "{}",
                e.message
            );
        }
        assert!(!d.path().join(".git/hook").exists());
        assert_eq!(
            fs::read(d.path().join("data/a.json")).unwrap(),
            b"{\"a\":1}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_fifo_is_refused_without_blocking() {
        let d = tree();
        let fifo = d.path().join("data/pipe");
        let made = std::process::Command::new("mkfifo").arg(&fifo).status();
        if !made.is_ok_and(|s| s.success()) {
            eprintln!("skipped: mkfifo is not available here");
            return;
        }
        let started = std::time::Instant::now();
        let e = reader(&d).read("data/pipe").unwrap_err();
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        assert_eq!(
            (e.code, e.refused),
            ("EACCES", Some(Refused::Path)),
            "{}",
            e.message
        );
        assert_eq!(
            e.message,
            "EACCES: permission denied, open 'data/pipe' (only regular files can be read)"
        );
    }

    #[cfg(unix)]
    #[test]
    fn an_append_to_a_fifo_is_refused_without_blocking() {
        let d = tree();
        let s = writer(&d);
        let fifo = d.path().join("out/pipe");
        let made = std::process::Command::new("mkfifo").arg(&fifo).status();
        if !made.is_ok_and(|s| s.success()) {
            eprintln!("skipped: mkfifo is not available here");
            return;
        }
        let started = std::time::Instant::now();
        let e = s.append("out/pipe", b"x", &ok).unwrap_err();
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        assert_eq!((e.code, e.refused), ("EACCES", Some(Refused::Path)));
        assert_eq!(
            e.message,
            "EACCES: permission denied, open 'out/pipe' (only regular files can be written)"
        );
    }

    #[test]
    fn folders_deletes_and_renames_work_inside_the_folder() {
        let d = tree();
        let s = writer(&d);
        s.write("out/a.txt", b"one").unwrap();
        s.mkdir("out/x/y", true).unwrap();
        s.mkdir("out", true).unwrap();
        assert_eq!(s.mkdir("out/x", false).unwrap_err().code, "EEXIST");
        assert_eq!(s.mkdir("out/q/r", false).unwrap_err().code, "ENOENT");
        s.rename("out/a.txt", "out/x/y/b.txt").unwrap();
        assert!(!d.path().join("out/a.txt").exists());
        assert_eq!(fs::read(d.path().join("out/x/y/b.txt")).unwrap(), b"one");
        s.unlink("out/x/y/b.txt").unwrap();
        assert!(!d.path().join("out/x/y/b.txt").exists());
        assert_eq!(s.unlink("out/x").unwrap_err().code, "EISDIR");
        assert_eq!(s.unlink("out/none").unwrap_err().code, "ENOENT");
    }

    #[test]
    fn folder_calls_under_read_access_fail_read_only() {
        let d = tree();
        let s = reader(&d);
        for e in [
            s.mkdir("data/m", false),
            s.unlink("data/a.json"),
            s.rename("data/a.json", "data/b.json"),
        ] {
            let e = e.unwrap_err();
            assert_eq!((e.code, e.refused), ("EROFS", Some(Refused::ReadOnly)));
        }
        assert!(d.path().join("data/a.json").exists());
        assert!(!d.path().join("data/m").exists());
    }

    #[test]
    fn folder_calls_outside_the_write_folder_are_refused_by_path() {
        let d = tree();
        let s = writer(&d);
        fs::write(d.path().join("r.yml"), "y").unwrap();
        s.write("out/k.txt", b"k").unwrap();
        let cases = [
            s.rename("r.yml", "out/r.yml"),
            s.rename("out/../r.yml", "out/r.yml"),
            s.rename("out/k.txt", "data/k.txt"),
            s.mkdir("data/m", true),
            s.mkdir("", true),
            s.unlink("data/a.json"),
        ];
        for e in cases {
            let e = e.unwrap_err();
            assert_eq!(
                (e.code, e.refused),
                ("EACCES", Some(Refused::Path)),
                "{}",
                e.message
            );
            assert!(e.message.starts_with("writing "), "{}", e.message);
        }
        let e = s.rename("r.yml", "out/r.yml").unwrap_err();
        assert_eq!(
            e.message,
            "writing r.yml is refused: it is outside the write folder out"
        );
        assert_eq!(fs::read(d.path().join("r.yml")).unwrap(), b"y");
        assert!(d.path().join("out/k.txt").exists());
        assert!(d.path().join("data/a.json").exists());
    }

    #[test]
    fn directory_renames_are_refused() {
        let d = tree();
        let s = writer(&d);
        s.mkdir("out/d", false).unwrap();
        let e = s.rename("out/d", "out/e").unwrap_err();
        assert_eq!((e.code, e.refused), ("EACCES", Some(Refused::Path)));
        assert_eq!(
            e.message,
            "writing out/d is refused: directories cannot be renamed"
        );
        assert!(d.path().join("out/d").is_dir());
    }

    #[test]
    fn a_symlink_is_never_removed_renamed_or_walked_through() {
        let d = tree();
        let s = writer(&d);
        if make_link(&d.path().join(".git"), &d.path().join("out/logs"), true).is_err()
            || make_link(
                &d.path().join("data/a.json"),
                &d.path().join("out/a.json"),
                false,
            )
            .is_err()
        {
            eprintln!("skipped: this platform cannot create symlinks here");
            return;
        }
        for e in [
            s.unlink("out/a.json"),
            s.rename("out/a.json", "out/b.json"),
            s.mkdir("out/logs/x", true),
        ] {
            assert_eq!(e.unwrap_err().code, "EACCES");
        }
        assert!(fs::symlink_metadata(d.path().join("out/a.json")).is_ok());
        assert!(!d.path().join(".git/x").exists());
    }

    /// Whether permission bits bind this process, probed by writing into a read-only folder,
    /// since root ignores them.
    #[cfg(unix)]
    fn modes_bind() -> bool {
        use std::os::unix::fs::PermissionsExt;
        let d = TempDir::new().unwrap();
        fs::set_permissions(d.path(), fs::Permissions::from_mode(0o555)).unwrap();
        let wrote = fs::write(d.path().join("probe"), "x").is_ok();
        fs::set_permissions(d.path(), fs::Permissions::from_mode(0o755)).unwrap();
        !wrote
    }

    #[cfg(unix)]
    #[test]
    fn a_recursive_mkdir_reports_the_os_error_it_hit() {
        use std::os::unix::fs::PermissionsExt;
        if !modes_bind() {
            eprintln!("skipped: permission bits do not bind root");
            return;
        }
        let d = tree();
        let s = writer(&d);
        fs::create_dir(d.path().join("out/ro")).unwrap();
        fs::set_permissions(d.path().join("out/ro"), fs::Permissions::from_mode(0o555)).unwrap();
        let e = s.mkdir("out/ro/x/y", true).unwrap_err();
        fs::set_permissions(d.path().join("out/ro"), fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!((e.code, e.refused), ("EACCES", None), "{}", e.message);
    }

    #[test]
    fn rename_errors_name_both_paths() {
        let d = tree();
        let s = writer(&d);
        s.write("out/a.txt", b"one").unwrap();
        assert_eq!(
            s.rename("out/none", "out/b").unwrap_err().message,
            "ENOENT: no such file or directory, rename 'out/none' -> 'out/b'"
        );
        assert_eq!(
            s.rename("out/a.txt", "out/q/b.txt").unwrap_err().message,
            "ENOENT: no such file or directory, rename 'out/a.txt' -> 'out/q/b.txt'"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_rename_refused_by_the_os_names_both_paths() {
        use std::os::unix::fs::PermissionsExt;
        if !modes_bind() {
            eprintln!("skipped: permission bits do not bind root");
            return;
        }
        let d = tree();
        let s = writer(&d);
        s.write("out/a.txt", b"one").unwrap();
        fs::create_dir(d.path().join("out/ro")).unwrap();
        fs::set_permissions(d.path().join("out/ro"), fs::Permissions::from_mode(0o555)).unwrap();
        let e = s.rename("out/a.txt", "out/ro/b.txt").unwrap_err();
        fs::set_permissions(d.path().join("out/ro"), fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            e.message,
            "EACCES: permission denied, rename 'out/a.txt' -> 'out/ro/b.txt'"
        );
    }

    #[test]
    fn a_recursive_mkdir_over_a_file_is_eexist_like_node() {
        let d = tree();
        let s = writer(&d);
        s.write("out/f", b"x").unwrap();
        let e = s.mkdir("out/f", true).unwrap_err();
        assert_eq!(e.message, "EEXIST: file already exists, mkdir 'out/f'");
        assert_eq!(s.mkdir("out/f/g", true).unwrap_err().code, "ENOTDIR");
    }
}
