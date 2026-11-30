//! Nofollow file access beneath a collection root.

// The fs installer wires this scope up; until then parts of the module are unused.
#![allow(dead_code)]

use std::io::{self, ErrorKind, Read};
use std::path::{Path, PathBuf};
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
}

/// A Node-shaped file error: `code` like `ENOENT`, the full message, and the refusal it records.
#[derive(Debug)]
pub(crate) struct FsError {
    pub(crate) code: &'static str,
    pub(crate) message: String,
    pub(crate) refused: Option<Refused>,
}

/// What `stat` reports about a file or folder.
#[derive(Debug)]
pub(crate) struct FsStat {
    pub(crate) size: u64,
    pub(crate) mtime_ms: f64,
    pub(crate) is_file: bool,
    pub(crate) is_dir: bool,
}

const SYMLINK_REASON: &str = "symbolic links are not followed";

impl FsError {
    fn natural(code: &'static str, syscall: &str, rel: &str) -> Self {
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
        let mut options = OpenOptions::new();
        options.read(true).follow(FollowSymlinks::No);
        let file = t
            .parent
            .open_with(name, &options)
            .map_err(|e| classify(&t.parent, name, &e, false, syscall, &t.rel))?;
        // Reading one byte past the cap tells a file over it apart from one exactly at it.
        let mut bytes = Vec::new();
        file.take(MAX_FS_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| FsError::io(&e, syscall, &t.rel))?;
        if bytes.len() as u64 > MAX_FS_BYTES {
            let mut e = FsError::natural("EFBIG", syscall, &t.rel);
            e.message.push_str(" (the limit is 10 MiB)");
            e.refused = Some(Refused::Limit);
            return Err(e);
        }
        Ok(bytes)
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
}
