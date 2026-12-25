//! When a paste waits for the disk, and what a disk that refuses costs.

use super::*;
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
