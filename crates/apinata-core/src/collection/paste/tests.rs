//! When a paste waits for the disk, and what a disk that refuses costs.

use super::*;
use crate::request::RequestKind;
use std::fs::File;
use std::io::{self, ErrorKind};
use std::sync::Mutex;
use tempfile::TempDir;

const ROOT: &str = "opencollection: 1.0.0\ninfo:\n  name: C\n";
const X: &str =
    "info:\n  name: x\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: https://x.test\n";

/// Counts the files it syncs and lists the directories, and refuses as told.
#[derive(Default)]
struct Probe {
    files: Mutex<usize>,
    dirs: Mutex<Vec<PathBuf>>,
    /// The number of the file whose sync fails, from 1, and how.
    bad_file: Option<(usize, ErrorKind)>,
    /// The number of the file whose sync panics, from 1.
    dies_at: Option<usize>,
    bad_dirs: Option<ErrorKind>,
}

impl Disk for Probe {
    fn sync_file(&self, file: &File) -> io::Result<()> {
        assert!(file.metadata()?.len() > 0, "synced once it is written");
        let mut files = self.files.lock().expect("lock");
        *files += 1;
        let file = *files;
        // Let go first, so that only this writer dies and not each one that asks for the lock.
        drop(files);
        assert_ne!(self.dies_at, Some(file), "dies as the test asked");
        match self.bad_file {
            Some((at, kind)) if at == file => Err(kind.into()),
            _ => Ok(()),
        }
    }

    fn sync_dir(&self, dir: &Path) -> io::Result<()> {
        self.dirs.lock().expect("lock").push(dir.to_path_buf());
        self.bad_dirs.map_or(Ok(()), |kind| Err(kind.into()))
    }
}

fn collection(files: &[&str]) -> (TempDir, Collection) {
    let dir = TempDir::new().expect("tempdir");
    fs::write(dir.path().join("opencollection.yml"), ROOT).expect("write");
    for rel in files {
        let path = dir.path().join(rel);
        fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        fs::write(path, X).expect("write");
    }
    let c = Collection::open(dir.path()).expect("opens");
    (dir, c)
}

fn ip(rel: &str) -> ItemPath {
    ItemPath::new(rel).expect("path")
}

/// The items of a folder with twelve requests, more than are written at once, and a nested one.
fn full_folder() -> (TempDir, Collection) {
    let mut files: Vec<String> = (0..12).map(|n| format!("f/{n}.yml")).collect();
    files.push("f/g/y.yml".into());
    collection(&files.iter().map(String::as_str).collect::<Vec<_>>())
}

#[test]
fn a_paste_for_a_cut_syncs_every_file_and_directory_it_adds_to() {
    let (_from, c) = full_folder();
    let (to, mut target) = collection(&[]);
    let (source, _) = c.paste_source(&ip("f")).expect("source").for_cut();
    let disk = Probe::default();
    (target.paste_onto(&disk, &ItemPath::root(), &source)).expect("pastes");
    // Thirteen requests and the `folder.yml` the copy gets.
    assert_eq!(*disk.files.lock().expect("lock"), 14);
    let mut dirs = disk.dirs.into_inner().expect("lock");
    dirs.sort();
    let root = to.path().to_path_buf();
    assert_eq!(dirs, [root.clone(), root.join("f"), root.join("f/g")]);

    let (source, _) = c.paste_source(&ip("f/1.yml")).expect("source").for_cut();
    let disk = Probe::default();
    (target.paste_onto(&disk, &ItemPath::root(), &source)).expect("pastes");
    assert_eq!(*disk.files.lock().expect("lock"), 1);
    assert_eq!(*disk.dirs.lock().expect("lock"), [root]);
}

#[test]
fn a_plain_copy_never_syncs() {
    let (_from, c) = full_folder();
    let (_to, mut target) = collection(&[]);
    let disk = Probe::default();
    for rel in ["f", "f/1.yml"] {
        let source = c.paste_source(&ip(rel)).expect("source");
        (target.paste_onto(&disk, &ItemPath::root(), &source)).expect("pastes");
    }
    assert_eq!(*disk.files.lock().expect("lock"), 0);
    assert!(disk.dirs.lock().expect("lock").is_empty());
}

#[test]
fn a_failed_sync_fails_the_paste_and_leaves_no_copy() {
    let (_from, c) = full_folder();
    let full = ErrorKind::StorageFull;
    for (rel, bad_file, bad_dirs) in [
        ("f", Some((1, full)), None),
        ("f", Some((9, full)), None),
        ("f", None, Some(full)),
        ("f/1.yml", Some((1, full)), None),
        ("f/1.yml", None, Some(full)),
    ] {
        let (to, mut target) = collection(&[]);
        let (source, _) = c.paste_source(&ip(rel)).expect("source").for_cut();
        let disk = Probe {
            bad_file,
            bad_dirs,
            ..Probe::default()
        };
        let err = (target.paste_onto(&disk, &ItemPath::root(), &source)).expect_err("fails");
        let TreeError::Io { source: why, .. } = &err else {
            panic!("{err:?}")
        };
        assert_eq!(why.kind(), full);
        let left = fs::read_dir(to.path()).expect("lists").count();
        assert_eq!(left, 1, "only opencollection.yml");
        assert!(target.folder(&ip("f")).is_none() && target.request(&ip("1.yml")).is_none());
    }
}

#[test]
fn a_writer_that_dies_fails_the_paste_and_leaves_no_copy() {
    let (_from, c) = full_folder();
    for at in [1, 9, 14] {
        let (to, mut target) = collection(&[]);
        let (source, _) = c.paste_source(&ip("f")).expect("source").for_cut();
        let disk = Probe {
            dies_at: Some(at),
            ..Probe::default()
        };
        let err = (target.paste_onto(&disk, &ItemPath::root(), &source)).expect_err("fails");
        assert!(matches!(err, TreeError::Io { .. }), "{err:?}");
        let left = fs::read_dir(to.path()).expect("lists").count();
        assert_eq!(left, 1, "only opencollection.yml");
        assert!(target.folder(&ip("f")).is_none());
    }
}

#[test]
fn a_disk_that_cannot_sync_still_takes_the_copy() {
    let (_from, c) = full_folder();
    for kind in [ErrorKind::Unsupported, ErrorKind::InvalidInput] {
        let (_to, mut target) = collection(&[]);
        let (source, _) = c.paste_source(&ip("f")).expect("source").for_cut();
        let disk = Probe {
            bad_file: Some((3, kind)),
            bad_dirs: Some(kind),
            ..Probe::default()
        };
        (target.paste_onto(&disk, &ItemPath::root(), &source)).expect("pastes");
        assert!(target.request(&ip("f/g/y.yml")).is_some());
    }
}

#[test]
fn a_file_that_is_there_already_is_never_written_over() {
    let dir = TempDir::new().expect("tempdir");
    let path = dir.path().join("x.yml");
    fs::write(&path, "mine").expect("write");
    let (_from, c) = collection(&["x.yml"]);
    let source = c.paste_source(&ip("x.yml")).expect("source");
    let Entry::File { copied, .. } = &*source.entry else {
        panic!("a file")
    };
    assert!(copied.kept.is_some());
    let err = create_synced(&path, Body::from(copied), None).expect_err("taken");
    assert_eq!(err.kind(), ErrorKind::AlreadyExists);
    assert_eq!(fs::read_to_string(&path).expect("read"), "mine");
}

#[test]
fn a_numbered_directory_numbers_the_name_in_a_kept_text() {
    let (dir, _) = collection(&["f/x.yml"]);
    let text = "# team\ninfo:\n  name: f # mine\n  type: folder\n  seq: 1\n";
    fs::write(dir.path().join("f/folder.yml"), text).expect("write");
    let c = Collection::open(dir.path()).expect("opens");
    let source = c.paste_source(&ip("f")).expect("source");
    let Entry::Dir {
        folder_file,
        children,
        ..
    } = &*source.entry
    else {
        panic!("a folder")
    };
    let copy = FolderCopy {
        stem: "f",
        name: "f",
        seq: 2,
        folder_file: folder_file.as_ref(),
        children,
    };
    let (path, kept) = (c.write_copy(&ItemPath::root(), &copy, None)).expect("writes");
    let written = fs::read_to_string(path.join(FOLDER_FILE)).expect("read");
    let expected = text
        .replace("name: f", "name: f 1")
        .replace("seq: 1", "seq: 2");
    assert_eq!(written, expected);
    assert_eq!(kept.expect("kept").text(), expected);
}

/// The kind after `kind`, so that a new one can't be left out here.
fn next_kind(kind: RequestKind) -> Option<RequestKind> {
    match kind {
        RequestKind::Http => Some(RequestKind::Graphql),
        RequestKind::Graphql => Some(RequestKind::Websocket),
        RequestKind::Websocket => Some(RequestKind::SocketIo),
        RequestKind::SocketIo => Some(RequestKind::Mcp),
        RequestKind::Mcp => Some(RequestKind::Grpc),
        RequestKind::Grpc => None,
    }
}

/// What the item at `path` is loaded as: a request's kind or another item's type.
fn loaded_as(c: &Collection, path: &ItemPath) -> String {
    match (c.request(path), c.opaque_item(path)) {
        (Some(request), None) => request.kind().label().to_owned(),
        (None, Some(other)) => format!("other {}", other.kind()),
        _ => "nothing".to_owned(),
    }
}

#[test]
fn a_copy_of_any_kind_is_loaded_as_opening_loads_it() {
    let (dir, mut c) = collection(&[]);
    let soap = "info:\n  name: soap\n  type: soap\n  seq: 1\nsoap:\n  url: https://x.test\n";
    fs::write(dir.path().join("soap.yml"), soap).expect("write");
    c.reload_path(&dir.path().join("soap.yml"));
    let mut items = vec![(ip("soap.yml"), "other soap".to_owned())];
    for kind in std::iter::successors(Some(RequestKind::Http), |kind| next_kind(*kind)) {
        let made = c.create_request_of_kind(&ItemPath::root(), kind.label(), kind);
        items.push((made.expect("creates"), kind.label().to_owned()));
    }
    let mut copies = Vec::new();
    for (item, kind) in &items {
        let source = c.paste_source(item).expect("source");
        let pasted = c.paste(&ItemPath::root(), &source).expect("pastes");
        let cloned = if c.opaque_item(item).is_some() {
            c.clone_opaque(item, "clone")
        } else {
            c.clone_request(item, "clone")
        };
        for copy in [pasted, cloned.expect("duplicates")] {
            assert_eq!(loaded_as(&c, &copy), *kind, "{copy}");
            copies.push((copy, kind));
        }
    }
    let opened = Collection::open(dir.path()).expect("opens");
    for (copy, kind) in copies {
        assert_eq!(loaded_as(&opened, &copy), *kind, "{copy} reopened");
    }
    let errors = |c: &Collection| -> Vec<PathBuf> {
        (c.load_errors().iter().map(|e| e.path().to_path_buf())).collect()
    };
    assert_eq!(errors(&c), errors(&opened));
}

#[test]
fn a_written_file_that_does_not_load_is_an_error_of_the_collection() {
    let (dir, mut c) = collection(&[]);
    let path = dir.path().join("bad.yml");
    fs::write(&path, "info: [").expect("write");
    let made = c.insert_file(&ItemPath::root(), &path).expect("there");
    assert_eq!(made, ip("bad.yml"));
    assert!(c.is_broken_item(&made));
}

/// A disk on which another program takes a new file away as soon as its folder is synced.
struct Thief(PathBuf);

impl Disk for Thief {
    fn sync_file(&self, _: &File) -> io::Result<()> {
        Ok(())
    }

    fn sync_dir(&self, _: &Path) -> io::Result<()> {
        fs::remove_file(&self.0)
    }
}

#[test]
fn a_paste_for_a_cut_fails_when_its_copy_does_not_load() {
    let (_from, c) = collection(&["x.yml"]);
    let (to, mut target) = collection(&[]);
    let (source, _) = c.paste_source(&ip("x.yml")).expect("source").for_cut();
    let disk = Thief(to.path().join("x.yml"));
    let pasted = target.paste_onto(&disk, &ItemPath::root(), &source);
    // The original is deleted once a paste succeeds, so a lost copy must not count as one.
    assert!(matches!(pasted, Err(TreeError::Io { .. })), "{pasted:?}");
}

/// A disk whose directories are swapped for a link to `outside` before the sync fails.
#[cfg(unix)]
struct Swaps {
    dir: PathBuf,
    outside: PathBuf,
}

#[cfg(unix)]
impl Disk for Swaps {
    fn sync_file(&self, _: &File) -> io::Result<()> {
        Ok(())
    }

    fn sync_dir(&self, _: &Path) -> io::Result<()> {
        if fs::symlink_metadata(&self.dir)?.is_dir() {
            fs::rename(&self.dir, self.dir.with_extension("kept"))?;
            std::os::unix::fs::symlink(&self.outside, &self.dir)?;
        }
        Err(ErrorKind::StorageFull.into())
    }
}

#[cfg(unix)]
#[test]
fn a_failed_paste_removes_nothing_behind_a_swapped_folder() {
    let (_from, c) = collection(&["f/y.yml", "x.yml"]);
    for rel in ["f", "x.yml"] {
        let (to, mut target) = collection(&["t/old/z.yml"]);
        // The outside folder has a file and a folder of the very names the copy got.
        let (outside, _) = collection(&["f/y.yml", "x.yml"]);
        let (source, _) = c.paste_source(&ip(rel)).expect("source").for_cut();
        let disk = Swaps {
            dir: to.path().join("t"),
            outside: outside.path().to_path_buf(),
        };
        (target.paste_onto(&disk, &ip("t"), &source)).expect_err("the sync failed");
        for kept in ["f/y.yml", "x.yml"] {
            assert!(outside.path().join(kept).exists(), "{rel}: {kept} is kept");
        }
        assert!(to.path().join("t.kept").join(rel).exists());
    }
}
