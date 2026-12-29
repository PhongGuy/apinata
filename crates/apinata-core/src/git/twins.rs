//! Names that git keeps apart and one disk may not: it can ignore case, or how an accent is
//! written.

use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::Path;

use super::dotenv::{printed, take_out};
use super::settle::config_bool;
use super::{GitError, GitOptions};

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

/// Whether the disk at `top` ignores case; git's setting answers only when `top` has no `.git`.
pub(super) fn folds(top: &Path, options: &GitOptions) -> Result<bool, GitError> {
    match ignores_case(top)? {
        Some(folds) => Ok(folds),
        None => config_bool(top, "core.ignorecase", false, options),
    }
}

/// Two names in one commit that are one file on a disk that ignores case, in git's order.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Pair {
    pub(super) first: String,
    pub(super) second: String,
}

/// The first pair among `paths`: the same name but for case, or a file and a folder of one name.
pub(super) fn pair<'a>(paths: impl IntoIterator<Item = &'a [u8]>) -> Option<Pair> {
    pairs(paths).into_iter().next()
}

/// Every pair: each path together with the earliest name it can't be beside. A name that is not
/// UTF-8 is in none, since its key could be that of another one.
fn pairs<'a>(paths: impl IntoIterator<Item = &'a [u8]>) -> Vec<Pair> {
    // From a key to the name that was met first, as it is spelled.
    let mut files: HashMap<String, &str> = HashMap::new();
    let mut folders: HashMap<String, &str> = HashMap::new();
    let mut found = Vec::new();
    let mut meet = |earlier: Option<&&str>, name: &str| {
        if let Some(earlier) = earlier.filter(|earlier| **earlier != name) {
            found.push(Pair {
                first: (*earlier).to_owned(),
                second: name.to_owned(),
            });
        }
    };
    for path in paths {
        let Ok(path) = std::str::from_utf8(path) else {
            continue;
        };
        let key = key(path.as_bytes());
        meet(files.get(&key), path);
        meet(folders.get(&key), path);
        // Lower case can change a name's length, so each folder is cut at its own `/`.
        let ends = path.match_indices('/').zip(folder_keys(&key));
        for ((end, _), folder_key) in ends {
            let folder = &path[..end];
            meet(files.get(folder_key), folder);
            if !folders.contains_key(folder_key) {
                folders.insert(folder_key.to_owned(), folder);
            }
        }
        files.entry(key).or_insert(path);
    }
    found
}

/// The path of every file in `commit`, as git's own bytes and in its order.
pub(super) fn names(
    top: &Path,
    commit: &str,
    options: &GitOptions,
) -> Result<Vec<Vec<u8>>, GitError> {
    let args = ["ls-tree", "-r", "-z", "--full-tree", "--name-only", commit];
    listed_names(&args, top, options)
}

/// The names that the git call `args` lists with `-z`.
pub(super) fn listed_names(
    args: &[&str],
    top: &Path,
    options: &GitOptions,
) -> Result<Vec<Vec<u8>>, GitError> {
    let text = printed(args, top, options)?;
    let names = text.split(|&b| b == 0).filter(|name| !name.is_empty());
    Ok(names.map(<[u8]>::to_vec).collect())
}

/// The pair in `commit` that the disk at `top` can't hold; `None` where it keeps names apart.
pub(super) fn pair_in(
    top: &Path,
    commit: &str,
    options: &GitOptions,
) -> Result<Option<Pair>, GitError> {
    if !folds(top, options)? {
        return Ok(None);
    }
    let names = names(top, commit, options)?;
    Ok(pair(names.iter().map(Vec::as_slice)))
}

/// The names in the index; `None`, and no git started, where the disk keeps names apart.
pub(super) fn index_names(
    top: &Path,
    options: &GitOptions,
) -> Result<Option<Vec<Vec<u8>>>, GitError> {
    match folds(top, options)? {
        true => listed_names(&LIST_INDEX, top, options).map(Some),
        false => Ok(None),
    }
}

const LIST_INDEX: [&str; 2] = ["ls-files", "-z"];

/// Undo what `add -A` did to a file that the index had under another name: take the new name out
/// again; the files stay. `before` holds the index's names from before the `add`, which had no
/// pair, or is `None` where the disk keeps names apart. `Unfinished`, naming the first two, when
/// there was a new name to take out.
pub(super) fn unstage_twins(
    top: &Path,
    before: Option<&HashSet<Vec<u8>>>,
    options: &GitOptions,
) -> Result<(), GitError> {
    let Some(before) = before else {
        return Ok(());
    };
    let now = listed_names(&LIST_INDEX, top, options)?;
    let found = pairs(now.iter().map(Vec::as_slice));
    let Some(Pair { first, second }) = found.first() else {
        return Ok(());
    };
    // With the folders, since a pair can be a file and a folder.
    let old: HashSet<&[u8]> = before.iter().flat_map(|path| with_folders(path)).collect();
    let is_new = |name: &str| !old.contains(name.as_bytes());
    // Git may list the new name first.
    let (had, new) = match is_new(first) && !is_new(second) {
        true => differing(second, first),
        false => differing(first, second),
    };
    let both = found.iter().flat_map(|pair| [&pair.first, &pair.second]);
    let taken: HashSet<&[u8]> = both
        .filter(|name| is_new(name))
        .map(|name| name.as_bytes())
        .collect();
    // Never a name from before: a merge or the user staged it, and the next commit would delete
    // that file for everybody.
    let out: Vec<Vec<u8>> = (now.iter())
        .filter(|path| !before.contains(*path))
        .filter(|path| with_folders(path).any(|part| taken.contains(part)))
        .cloned()
        .collect();
    let corrected = take_out(top, &out, options).and_then(|()| {
        let left = listed_names(&LIST_INDEX, top, options)?;
        match pair(left.iter().map(Vec::as_slice)) {
            None => Ok(()),
            Some(_) => Err(GitError::Malformed("git left it there".to_owned())),
        }
    });
    let same = format!(
        "Nothing was committed: {had} and {new} are the same name on this computer's disk, and"
    );
    Err(GitError::Unfinished(match corrected {
        Ok(()) => format!(
            "{same} such a rename can't be sent to your team. Go back to {had} or choose another \
             name, then try again."
        ),
        Err(why) => format!("{same} {}", stuck(&why.to_string(), new)),
    }))
}

/// The end of the text when `new` could not be taken out of the index. Left staged, the next call
/// takes the pair for one that git staged, so it names a command, or the guide when a shell could
/// read more than a name in `new`.
fn stuck(why: &str, new: &str) -> String {
    let why = why.trim_end().trim_end_matches('.');
    let harmless = |c: char| c.is_alphanumeric() || " ._-/".contains(c);
    let way_out = match !new.starts_with('-') && new.chars().all(harmless) {
        true => format!(
            "Run git restore --staged -- \"{new}\" in the repository's folder, then try again."
        ),
        false => "See the guide.".to_owned(),
    };
    format!("git's index could not be corrected: {why}. {way_out}")
}

/// The folders above git's `path`, the highest first, then `path` itself.
fn with_folders(path: &[u8]) -> impl Iterator<Item = &[u8]> {
    let slashes = path.iter().enumerate().filter(|(_, b)| **b == b'/');
    let ends = slashes.map(|(at, _)| at).chain([path.len()]);
    ends.map(|end| &path[..end])
}

/// Both names up to and including the last part in which they differ.
fn differing<'a>(one: &'a str, two: &'a str) -> (&'a str, &'a str) {
    let mut cut = (one, two);
    let (mut one_end, mut two_end) = (0, 0);
    for (a, b) in one.split('/').zip(two.split('/')) {
        one_end += a.len();
        two_end += b.len();
        if a != b {
            cut = (&one[..one_end], &two[..two_end]);
        }
        // Past the `/`.
        one_end += 1;
        two_end += 1;
    }
    cut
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

    #[test]
    fn a_pair_is_two_names_that_one_file_can_have() {
        type Row<'a> = (&'a [&'a [u8]], Option<(&'a str, &'a str)>);
        let rows: [Row<'_>; 12] = [
            (
                &[b"Foo.yml", b"a", b"foo.yml"],
                Some(("Foo.yml", "foo.yml")),
            ),
            (&[b"A/x", b"a"], Some(("A", "a"))),
            (&[b"A", b"a/x"], Some(("A", "a"))),
            (&[b"A/B/x", b"a/b"], Some(("A/B", "a/b"))),
            (&[b"A/x", b"a/x"], Some(("A/x", "a/x"))),
            (
                &["\u{c9}.yml".as_bytes(), "\u{e9}.yml".as_bytes()],
                Some(("\u{c9}.yml", "\u{e9}.yml")),
            ),
            // This letter's lower case is longer than itself.
            (
                &["\u{130}/x".as_bytes(), "i\u{307}".as_bytes()],
                Some(("\u{130}", "i\u{307}")),
            ),
            // Folders that differ only in case hold the same files, which is fine.
            (&[b"A/x", b"a/y"], None),
            (&[b"a", b"b/a", b"ab"], None),
            // One accent written in two ways is not looked for.
            (&["e\u{301}".as_bytes(), "\u{e9}".as_bytes()], None),
            (&[b"\xfe", b"\xff"], None),
            (&[], None),
        ];
        for (paths, want) in rows {
            let got = pair(paths.iter().copied());
            let got = got.as_ref().map(|p| (p.first.as_str(), p.second.as_str()));
            assert_eq!(got, want, "{paths:?}");
        }
    }

    #[test]
    fn names_are_cut_after_the_last_part_that_differs() {
        for (one, two, want) in [
            ("\u{c9}/x.yml", "\u{e9}/x.yml", ("\u{c9}", "\u{e9}")),
            ("\u{c9}/B/x", "\u{e9}/b/x", ("\u{c9}/B", "\u{e9}/b")),
            ("A/\u{c9}/x", "A/\u{e9}/x", ("A/\u{c9}", "A/\u{e9}")),
            (
                "\u{c9}/X.yml",
                "\u{e9}/x.yml",
                ("\u{c9}/X.yml", "\u{e9}/x.yml"),
            ),
            ("Foo.yml", "foo.yml", ("Foo.yml", "foo.yml")),
        ] {
            assert_eq!(differing(one, two), want);
        }
    }

    // The command is there to be pasted, so a shell must read the name as nothing but a name.
    #[test]
    fn a_command_is_shown_only_for_a_plain_name() {
        let start = "git's index could not be corrected: it is locked.";
        for name in ["\u{e9}.yml", "My folder/\u{e9}.yml"] {
            let command =
                format!("Run git restore --staged -- \"{name}\" in the repository's folder");
            let want = format!("{start} {command}, then try again.");
            assert_eq!(stuck("it is locked.\n", name), want);
        }
        for name in [
            "$(x).yml",
            "`x`.yml",
            "\"x.yml",
            "x\\.yml",
            "%A%.yml",
            "-\u{e9}.yml",
        ] {
            let want = format!("{start} See the guide.");
            assert_eq!(stuck("it is locked.\n", name), want, "{name}");
        }
    }

    #[test]
    fn every_pair_is_found() {
        let paths: [&[u8]; 6] = [b"A/x", b"A/y", b"Foo", b"a/x", b"a/y", b"foo"];
        let got: Vec<_> = (pairs(paths).into_iter())
            .map(|pair| (pair.first, pair.second))
            .collect();
        let want = [("A/x", "a/x"), ("A/y", "a/y"), ("Foo", "foo")];
        assert_eq!(got, want.map(|(a, b)| (a.to_owned(), b.to_owned())));
    }

    // Git lists a file with a conflict once for each side.
    #[test]
    fn one_name_listed_three_times_is_no_pair() {
        let paths: [&[u8]; 4] = [b"a", b"a", b"a", b"b/x"];
        assert!(pairs(paths).is_empty());
        let paths: [&[u8]; 4] = [b"A", b"A", b"a", b"a"];
        let found = pairs(paths);
        assert!(!found.is_empty());
        assert!(found.iter().all(|p| (&*p.first, &*p.second) == ("A", "a")));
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
