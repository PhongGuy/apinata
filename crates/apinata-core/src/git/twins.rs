//! Names that git keeps apart and one disk may not: it can ignore case, or how an accent is
//! written.

use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::Path;

/// The folders above `rel` below the top, the nearest first.
pub(super) fn above(rel: &Path) -> impl Iterator<Item = &Path> {
    rel.ancestors()
        .skip(1)
        .take_while(|folder| !folder.as_os_str().is_empty())
}

/// Whether nothing is at the path that was asked for; a file above it means the same.
pub(super) fn not_there(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

/// Git's `path` in lower case, equal for two names that differ only in case.
pub(super) fn key(path: &[u8]) -> String {
    String::from_utf8_lossy(path).to_lowercase()
}

/// The keys of the folders above the path with this `key`.
pub(super) fn folder_keys(key: &str) -> impl Iterator<Item = &str> {
    key.match_indices('/').map(|(at, _)| &key[..at])
}

/// Whether both paths lead to one entry of the disk. When neither is there, `folds` answers: a
/// disk that ignores case would keep both names in one place.
pub(super) fn one_file(top: &Path, a: &Path, b: &Path, folds: bool) -> io::Result<bool> {
    Ok(match (entry(&top.join(a))?, entry(&top.join(b))?) {
        (Some(a), Some(b)) => a == b,
        (None, None) => folds,
        _ => false,
    })
}

/// Whether the folder `top` ignores case, asked of its own `.git`; `None` without one.
pub(super) fn ignores_case(top: &Path) -> io::Result<Option<bool>> {
    let Some(git) = entry(&top.join(".git"))? else {
        return Ok(None);
    };
    Ok(Some(entry(&top.join(".GIT"))? == Some(git)))
}

/// What tells one entry of the disk from another.
#[cfg(unix)]
pub(super) type Entry = (u64, u64);
#[cfg(not(unix))]
pub(super) type Entry = std::path::PathBuf;

/// The entry at `path` itself, never what a link there leads to; `None` when nothing is there.
#[cfg(unix)]
pub(super) fn entry(path: &Path) -> io::Result<Option<Entry>> {
    use std::os::unix::fs::MetadataExt as _;
    match path.symlink_metadata() {
        Ok(meta) => Ok(Some((meta.dev(), meta.ino()))),
        Err(e) if not_there(&e) => Ok(None),
        Err(e) => Err(e),
    }
}

/// As on Unix, by the path as the system spells it.
#[cfg(not(unix))]
pub(super) fn entry(path: &Path) -> io::Result<Option<Entry>> {
    let meta = match path.symlink_metadata() {
        Ok(meta) => meta,
        Err(e) if not_there(&e) => return Ok(None),
        Err(e) => return Err(e),
    };
    let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
        return path.canonicalize().map(Some);
    };
    if !meta.is_symlink() {
        return path.canonicalize().map(Some);
    }
    // The system would answer with the link's target, so only the folder is asked for, and the
    // name is taken as the folder lists it.
    let folder = folder.canonicalize()?;
    let mut spelled = name.to_owned();
    for entry in fs::read_dir(&folder)? {
        let there = entry?.file_name();
        if there == name {
            return Ok(Some(folder.join(name)));
        }
        if lower(&there) == lower(name) {
            spelled = there;
        }
    }
    Ok(Some(folder.join(spelled)))
}

fn lower(name: &OsStr) -> String {
    name.to_string_lossy().to_lowercase()
}

/// Whether the folder that holds `rel` lists it by exactly its name. The folders above may differ
/// in case, since two names of one folder hold the same files.
pub(super) fn listed(top: &Path, rel: &Path) -> io::Result<bool> {
    let mut folder = top.to_path_buf();
    let mut parts = rel.components().peekable();
    while let Some(part) = parts.next() {
        let name = part.as_os_str();
        let last = parts.peek().is_none();
        let mut found = false;
        for entry in fs::read_dir(&folder)? {
            let there = entry?.file_name();
            if there == name || (!last && lower(&there) == lower(name)) {
                found = true;
                break;
            }
        }
        if !found {
            return Ok(false);
        }
        folder.push(name);
    }
    Ok(true)
}

/// Number each of `paths` so that no two with one number can overwrite each other, whatever the
/// disk makes of case. Nearly always every number is 0.
pub(super) fn layers(paths: &[&[u8]]) -> Vec<usize> {
    #[derive(Default)]
    struct Layer {
        files: HashSet<String>,
        folders: HashSet<String>,
    }
    let mut layers: Vec<Layer> = Vec::new();
    let mut numbers = Vec::new();
    for path in paths {
        let key = key(path);
        let free = |layer: &Layer| {
            !layer.files.contains(&key)
                && !layer.folders.contains(&key)
                && !folder_keys(&key).any(|folder| layer.files.contains(folder))
        };
        let number = layers.iter().position(free).unwrap_or(layers.len());
        if number == layers.len() {
            layers.push(Layer::default());
        }
        let layer = &mut layers[number];
        layer.folders.extend(folder_keys(&key).map(str::to_owned));
        layer.files.insert(key);
        numbers.push(number);
    }
    numbers
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_that_could_overwrite_each_other_get_folders_of_their_own() {
        let paths: [&[u8]; 6] = [b"Foo", b"foo", b"FOO", b"A/x", b"a", b"a/y"];
        assert_eq!(layers(&paths), [0, 1, 2, 0, 1, 0]);
    }

    // On a disk that keeps both spellings apart the second is simply not listed.
    #[test]
    fn a_name_is_listed_only_as_it_is_spelled() {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir(dir.path().join("Users")).unwrap();
        fs::write(dir.path().join("Users/caf\u{e9}.yml"), "").unwrap();
        let listed = |rel: &str| listed(dir.path(), Path::new(rel)).unwrap();
        assert!(listed("Users/caf\u{e9}.yml"));
        assert!(!listed("Users/cafe\u{301}.yml"));
        assert!(!listed("Users/CAF\u{c9}.yml"));
        assert!(!listed("other.yml"));
    }

    #[cfg(windows)]
    #[test]
    fn a_link_is_an_entry_of_its_own() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("file"), "").unwrap();
        for (to, link) in [("file", "link"), ("nowhere", "gone")] {
            std::os::windows::fs::symlink_file(to, dir.path().join(link)).unwrap();
        }
        let one =
            |a: &str, b: &str| one_file(dir.path(), Path::new(a), Path::new(b), false).unwrap();
        assert!(!one("link", "file"));
        assert!(one("link", "LINK"));
        assert!(one("gone", "GONE"));
        assert!(one("file", "FILE"));
    }
}
