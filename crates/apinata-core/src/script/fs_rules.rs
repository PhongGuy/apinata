//! Lexical path rules for script file access and the check a write folder must pass.

use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

/// Why a script's path is refused before anything is opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PathRefusal {
    Climbs,
    Outside,
    Hidden,
    Alias,
}

impl PathRefusal {
    /// The refusal as a short sentence fragment for error messages.
    pub(crate) fn reason(self) -> &'static str {
        match self {
            Self::Climbs => "the path climbs above the collection",
            Self::Outside => "the path is outside the collection",
            Self::Hidden => "names starting with a dot are refused",
            Self::Alias => "the name could alias another name on Windows",
        }
    }
}

/// `given` (relative to `root`, or absolute inside it) as a normalised relative path; empty
/// means the root itself. `.` components drop, `..` pops and may not climb above the root.
pub(crate) fn relative_path(root: &Path, given: &str) -> Result<PathBuf, PathRefusal> {
    let path = Path::new(given);
    let relative = if path.is_absolute() {
        // An absolute path counts only once it has been resolved lexically and still sits
        // beneath the root, taken as given or, failing that, in its canonical form.
        let plain = fold_beneath(path, root)?;
        let relative = match plain {
            Some(relative) => Some(relative),
            None => match std::fs::canonicalize(root) {
                Ok(canonical) => fold_beneath(path, &canonical)?,
                Err(_) => None,
            },
        };
        relative.ok_or(PathRefusal::Outside)?
    } else if path.has_root() {
        // A rooted path without a drive names a different place on every Windows drive.
        return Err(PathRefusal::Outside);
    } else {
        path.to_path_buf()
    };

    // Walk the relative remainder: every name must be safe, and a `..` that would leave
    // the root is refused outright rather than allowed to re-enter it later.
    let mut out = PathBuf::new();
    for component in relative.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    return Err(PathRefusal::Climbs);
                }
            }
            Component::Normal(name) => {
                check_name(&name.to_string_lossy())?;
                out.push(name);
            }
            Component::RootDir | Component::Prefix(_) => return Err(PathRefusal::Outside),
        }
    }
    Ok(out)
}

/// Folds `.` and `..` out of the absolute `path` and returns what remains beneath `root`, or
/// `None` when it ends up elsewhere. A name met beneath the root is checked even when a later
/// `..` removes it again.
fn fold_beneath(path: &Path, root: &Path) -> Result<Option<PathBuf>, PathRefusal> {
    let mut flat = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                flat.pop();
            }
            Component::Normal(name) => {
                if flat.starts_with(root) {
                    check_name(&name.to_string_lossy())?;
                }
                flat.push(name);
            }
            other => flat.push(other),
        }
    }
    Ok(flat.strip_prefix(root).ok().map(Path::to_path_buf))
}

/// Refuses a dot name, and any name Windows could resolve to a different file: separators
/// or stream colons inside it, a trailing dot or space, or an 8.3 short-name shape.
fn check_name(name: &str) -> Result<(), PathRefusal> {
    if name.starts_with('.') {
        return Err(PathRefusal::Hidden);
    }
    if name.contains(['\\', ':']) || name.ends_with(['.', ' ']) || is_short_name(name) {
        return Err(PathRefusal::Alias);
    }
    Ok(())
}

/// Whether the stem (text before the first dot) ends in `~` and one or more digits.
fn is_short_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name);
    stem.rsplit_once('~')
        .is_some_and(|(_, digits)| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
}

/// Why a folder cannot be a script write folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum WriteFolderError {
    /// The folder is the collection root itself.
    #[error("the write folder cannot be the collection root")]
    Root,
    /// The folder lies outside the collection.
    #[error("the write folder must be inside the collection")]
    Outside,
    /// The folder or one of its parents has a name starting with a dot.
    #[error("the write folder cannot be or sit inside a folder whose name starts with a dot")]
    Hidden,
    /// The folder is or sits inside `node_modules` or `environments`.
    #[error("the write folder cannot be or sit inside node_modules or environments")]
    Reserved,
    /// A name on the path could alias another name on Windows.
    #[error("the write folder's name could alias another name on Windows")]
    Alias,
    /// The path passes through a symbolic link.
    #[error("the write folder's path cannot pass through a symbolic link")]
    Symlink,
    /// A name on the path is not valid Unicode.
    #[error("the write folder's name is not valid Unicode")]
    NotUnicode,
    /// The folder does not exist.
    #[error("the write folder does not exist")]
    Missing,
    /// The path names something other than a folder.
    #[error("the write folder is not a folder")]
    NotDirectory,
    /// A folder on the path could not be looked at, for example for lack of permission.
    #[error("the write folder could not be checked: {0}")]
    Unreadable(ErrorKind),
}

/// Whether `folder` (relative to `root`, or absolute inside it) may be a write folder.
///
/// The path is checked lexically first, then every folder from the root down is looked at
/// without following links. Errors with the first rule the folder breaks.
pub fn check_write_folder(root: &Path, folder: &Path) -> Result<(), WriteFolderError> {
    // The trust file stores only plain names, so a `.` or `..` is refused here too rather
    // than normalised into a folder it would never store.
    if folder
        .components()
        .any(|c| matches!(c, Component::CurDir | Component::ParentDir))
    {
        return Err(WriteFolderError::Outside);
    }
    let relative =
        relative_path(root, &folder.to_string_lossy()).map_err(|refusal| match refusal {
            PathRefusal::Climbs | PathRefusal::Outside => WriteFolderError::Outside,
            PathRefusal::Hidden => WriteFolderError::Hidden,
            PathRefusal::Alias => WriteFolderError::Alias,
        })?;
    if relative.as_os_str().is_empty() {
        return Err(WriteFolderError::Root);
    }
    let reserved = relative.components().any(|c| {
        let name = c.as_os_str().to_string_lossy();
        name.eq_ignore_ascii_case("node_modules") || name.eq_ignore_ascii_case("environments")
    });
    if reserved {
        return Err(WriteFolderError::Reserved);
    }

    let mut current = root.to_path_buf();
    for component in relative.components() {
        current.push(component);
        let meta = std::fs::symlink_metadata(&current).map_err(|e| match e.kind() {
            ErrorKind::NotFound => WriteFolderError::Missing,
            kind => WriteFolderError::Unreadable(kind),
        })?;
        if meta.file_type().is_symlink() {
            return Err(WriteFolderError::Symlink);
        }
        if !meta.is_dir() {
            return Err(WriteFolderError::NotDirectory);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};

    fn rel(given: &str) -> Result<PathBuf, PathRefusal> {
        relative_path(Path::new("/c/root"), given)
    }

    #[test]
    fn relative_paths_drop_dots_and_stay_beneath_the_root() {
        assert_eq!(rel("a/./b"), Ok(PathBuf::from("a/b")));
        assert_eq!(rel("a/../b"), Ok(PathBuf::from("b")));
        assert_eq!(rel("."), Ok(PathBuf::new()));
        assert_eq!(rel(""), Ok(PathBuf::new()));
        assert_eq!(rel("../x"), Err(PathRefusal::Climbs));
        assert_eq!(rel("a/../../x"), Err(PathRefusal::Climbs));
        assert_eq!(rel("a/../../root/x"), Err(PathRefusal::Climbs));
    }

    #[cfg(unix)]
    #[test]
    fn absolute_paths_count_only_inside_the_root() {
        assert_eq!(rel("/c/root/a/b"), Ok(PathBuf::from("a/b")));
        assert_eq!(rel("/c/root"), Ok(PathBuf::new()));
        assert_eq!(rel("/c/rootx/a"), Err(PathRefusal::Outside));
        assert_eq!(rel("/etc/passwd"), Err(PathRefusal::Outside));
        assert_eq!(rel("/c/root/../root2/a"), Err(PathRefusal::Outside));
        assert_eq!(rel("a/b\\c"), Err(PathRefusal::Alias));
        assert_eq!(rel("/c/root/.git/../a"), Err(PathRefusal::Hidden));
    }

    #[test]
    fn hidden_and_alias_names_are_refused_anywhere_in_the_path() {
        for given in [".git/config", "a/.env", "a/.envrc", "a/..b"] {
            assert_eq!(rel(given), Err(PathRefusal::Hidden), "{given}");
        }
        for given in ["GIT~1/config", "a/PROGRA~12.TXT", "a/x.", "a/x ", "a/b:c"] {
            assert_eq!(rel(given), Err(PathRefusal::Alias), "{given}");
        }
        for given in ["a~b/c", "notes~", "v1.2/x.json", "data/a b.json", "x~y1"] {
            assert!(rel(given).is_ok(), "{given}");
        }
    }
}
