//! `discard` and `undo_discard` against real repositories in a sandbox, with a fake trash that
//! never touches the platform's.

use crate::common::NoBinHere;
use crate::git_support;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use apinata_core::{
    DiscardError, FileStatus, GitError, GitState, Trash, TrashError, TrashHandle,
    collection_status_with, discard, repo_lock, undo_discard,
};
use git_support::{Sandbox, write};
use tempfile::TempDir;

/// A trash that moves items into its own temporary directory, or refuses them all.
#[derive(Debug)]
struct FakeBin {
    dir: TempDir,
    next: Mutex<u32>,
    available: bool,
    // The trash call, from 1, that fails; later ones fail too.
    refuse_from: Option<u32>,
    // What every restore fails with, instead of restoring.
    restore_fails: Option<fn() -> TrashError>,
}

impl FakeBin {
    fn new() -> FakeBin {
        FakeBin {
            dir: TempDir::new().expect("tempdir"),
            next: Mutex::new(0),
            available: true,
            refuse_from: None,
            restore_fails: None,
        }
    }
    fn none() -> FakeBin {
        FakeBin {
            available: false,
            ..FakeBin::new()
        }
    }
    /// The bytes of the `n`th trashed item, from 1.
    fn held(&self, n: u32) -> Vec<u8> {
        fs::read(self.dir.path().join(format!("item{n}"))).expect("in the trash")
    }
    fn len(&self) -> usize {
        fs::read_dir(self.dir.path()).expect("read").count()
    }
}

impl Trash for FakeBin {
    fn available(&self) -> bool {
        self.available
    }
    fn trash(&self, path: &Path) -> Result<TrashHandle, TrashError> {
        if !self.available {
            return Err(TrashError::Unavailable("no trash".into()));
        }
        let mut n = self.next.lock().expect("lock");
        *n += 1;
        if self.refuse_from.is_some_and(|from| *n >= from) {
            return Err(TrashError::Failed("refused".into()));
        }
        let id = OsString::from(format!("item{n}"));
        fs::rename(path, self.dir.path().join(&id))
            .map_err(|e| TrashError::Failed(e.to_string()))?;
        Ok(TrashHandle::new(path.to_path_buf(), id))
    }
    fn restore(&self, handle: &TrashHandle) -> Result<(), TrashError> {
        if let Some(fail) = self.restore_fails {
            return Err(fail());
        }
        fs::rename(self.dir.path().join(handle.id()), handle.original())
            .map_err(|e| TrashError::Failed(e.to_string()))
    }
}

/// Repository `r` with `col/{a,b,c}.yml` and `other/o.txt` committed; returns (repo, col).
fn committed(sb: &Sandbox) -> (PathBuf, PathBuf) {
    let repo = sb.repo("r");
    for name in ["a", "b", "c"] {
        write(&repo, &format!("col/{name}.yml"), &format!("{name}\n"));
    }
    write(&repo, "other/o.txt", "o\n");
    sb.commit_all(&repo, "base");
    (repo.clone(), repo.join("col"))
}

fn changes(sb: &Sandbox, col: &Path) -> BTreeMap<String, FileStatus> {
    match collection_status_with(col, &sb.options()).expect("status") {
        GitState::Repo(s) => s
            .files
            .into_iter()
            .map(|(p, f)| (p.to_string_lossy().into_owned(), f))
            .collect(),
        other => panic!("{other:?}"),
    }
}

fn read(col: &Path, rel: &str) -> Vec<u8> {
    fs::read(col.join(rel)).expect("on disk")
}

#[test]
fn a_modified_file_goes_to_the_trash_and_head_comes_back_staged_and_on_disk() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    write(&col, "a.yml", "staged\n");
    sb.git(&repo, &["add", "col/a.yml"]);
    write(&col, "a.yml", "mine\n");
    let bin = FakeBin::new();
    let done = discard(&col, &["a.yml"], &bin, &sb.options()).expect("discards");
    assert_eq!(bin.held(1), b"mine\n");
    assert_eq!(read(&col, "a.yml"), b"a\n");
    assert!(
        changes(&sb, &col).is_empty(),
        "index and worktree match HEAD"
    );
    // The staged version differed from the file on disk and nothing kept it.
    assert!(!done.undoable());
}

#[test]
fn a_deleted_file_comes_back_from_head_whether_or_not_the_deletion_was_staged() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    fs::remove_file(col.join("a.yml")).unwrap();
    sb.git(&repo, &["rm", "-q", "col/b.yml"]);
    let bin = FakeBin::new();
    discard(&col, &["a.yml"], &bin, &sb.options()).expect("a");
    discard(&col, &["b.yml"], &bin, &sb.options()).expect("b");
    assert_eq!(read(&col, "a.yml"), b"a\n");
    assert_eq!(read(&col, "b.yml"), b"b\n");
    assert_eq!(bin.len(), 0, "nothing was on disk to keep");
    assert!(changes(&sb, &col).is_empty());
}

#[test]
fn an_untracked_file_is_moved_to_the_trash_never_unlinked() {
    let sb = Sandbox::new();
    let (_repo, col) = committed(&sb);
    write(&col, "new.yml", "new\n");
    let bin = FakeBin::new();
    discard(&col, &["new.yml"], &bin, &sb.options()).expect("discards");
    assert!(!col.join("new.yml").exists());
    assert_eq!(bin.held(1), b"new\n");
    assert!(changes(&sb, &col).is_empty());
}

#[test]
fn an_added_file_is_trashed_then_unstaged() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    write(&col, "new.yml", "new\n");
    sb.git(&repo, &["add", "col/new.yml"]);
    let bin = FakeBin::new();
    discard(&col, &["new.yml"], &bin, &sb.options()).expect("discards");
    assert!(!col.join("new.yml").exists());
    assert_eq!(bin.held(1), b"new\n");
    assert_eq!(sb.git(&repo, &["ls-files", "col/new.yml"]), "");
    assert!(changes(&sb, &col).is_empty());
}

#[test]
fn a_staged_rename_restores_both_paths() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    sb.git(&repo, &["mv", "col/c.yml", "col/c2.yml"]);
    write(&col, "c2.yml", "c edited\n");
    assert_eq!(
        changes(&sb, &col).get("c2.yml"),
        Some(&FileStatus::Renamed {
            from: PathBuf::from("c.yml")
        })
    );
    let bin = FakeBin::new();
    let done = discard(&col, &["c2.yml"], &bin, &sb.options()).expect("discards");
    assert_eq!(read(&col, "c.yml"), b"c\n");
    assert!(!col.join("c2.yml").exists());
    assert_eq!(bin.held(1), b"c edited\n");
    assert!(changes(&sb, &col).is_empty());
    undo_discard(&col, &done, &bin, &sb.options()).expect("undoes");
    assert!(
        !col.join("c.yml").exists(),
        "git's restored copy is removed"
    );
    assert_eq!(read(&col, "c2.yml"), b"c edited\n");
}

// What `git restore --source=HEAD --staged --worktree` does with paths HEAD lacks: an added
// path leaves the index and the disk, and a rename's new path is restored alone.
#[test]
fn git_restore_drops_an_added_path_and_restores_only_the_named_side_of_a_rename() {
    let sb = Sandbox::new();
    let (repo, _col) = committed(&sb);
    write(&repo, "col/new.yml", "new\n");
    sb.git(&repo, &["add", "col/new.yml"]);
    sb.git(&repo, &["mv", "col/c.yml", "col/c2.yml"]);
    let restore = ["restore", "--source=HEAD", "--staged", "--worktree", "--"];
    sb.git(&repo, &[&restore[..], &["col/new.yml"]].concat());
    assert!(!repo.join("col/new.yml").exists());
    assert_eq!(sb.git(&repo, &["ls-files", "col/new.yml"]), "");
    sb.git(&repo, &[&restore[..], &["col/c2.yml"]].concat());
    assert!(!repo.join("col/c2.yml").exists());
    assert!(!repo.join("col/c.yml").exists(), "the old side stays gone");
    assert_eq!(
        sb.git(&repo, &["status", "--porcelain", "--", "col"])
            .trim(),
        "D  col/c.yml"
    );
}

#[test]
fn a_conflicted_file_is_refused_and_left_alone() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    sb.git(&repo, &["checkout", "-q", "-b", "side"]);
    write(&col, "a.yml", "side\n");
    sb.commit_all(&repo, "side");
    sb.git(&repo, &["checkout", "-q", "main"]);
    write(&col, "a.yml", "main\n");
    sb.commit_all(&repo, "main");
    sb.git_fails(&repo, &["merge", "-q", "side"]);
    let before = read(&col, "a.yml");
    let bin = FakeBin::new();
    let got = discard(&col, &["a.yml"], &bin, &sb.options());
    assert!(matches!(got, Err(DiscardError::Conflicted(_))), "{got:?}");
    assert_eq!(read(&col, "a.yml"), before);
    assert_eq!(bin.len(), 0);
    assert_eq!(changes(&sb, &col)["a.yml"], FileStatus::Conflicted);
}

#[test]
fn without_a_trash_a_modified_file_is_restored_for_good() {
    let sb = Sandbox::new();
    let (_repo, col) = committed(&sb);
    write(&col, "a.yml", "mine\n");
    let done = discard(&col, &["a.yml"], &FakeBin::none(), &sb.options()).expect("discards");
    assert_eq!(read(&col, "a.yml"), b"a\n");
    assert!(!done.undoable());
}

#[test]
fn without_a_trash_an_untracked_or_added_file_is_refused() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    write(&col, "new.yml", "new\n");
    write(&col, "added.yml", "added\n");
    sb.git(&repo, &["add", "col/added.yml"]);
    for rel in ["new.yml", "added.yml"] {
        let got = discard(&col, &[rel], &FakeBin::none(), &sb.options());
        assert!(matches!(got, Err(DiscardError::NeedsTrash(_))), "{got:?}");
    }
    assert_eq!(read(&col, "new.yml"), b"new\n");
    assert_eq!(read(&col, "added.yml"), b"added\n");
    assert_eq!(changes(&sb, &col)["added.yml"], FileStatus::Added);
}

#[test]
fn a_held_repository_lock_leaves_everything_as_it_was() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    write(&col, "a.yml", "mine\n");
    let lock = repo_lock(&repo, Duration::ZERO, &sb.options()).expect("free");
    assert!(lock.is_held());
    let bin = FakeBin::new();
    let got = discard(&col, &["a.yml"], &bin, &sb.options());
    assert!(matches!(got, Err(DiscardError::Busy(_))), "{got:?}");
    assert_eq!(read(&col, "a.yml"), b"mine\n");
    assert_eq!(bin.len(), 0);
}

#[test]
fn undo_puts_back_the_exact_bytes() {
    let sb = Sandbox::new();
    let (_repo, col) = committed(&sb);
    let mine: &[u8] = b"line one\r\nline two\r\n\xff\xfe no newline";
    fs::write(col.join("a.yml"), mine).unwrap();
    write(&col, "new.yml", "new\n");
    let bin = FakeBin::new();
    let a = discard(&col, &["a.yml"], &bin, &sb.options()).expect("a");
    let new = discard(&col, &["new.yml"], &bin, &sb.options()).expect("new");
    undo_discard(&col, &a, &bin, &sb.options()).expect("undo a");
    undo_discard(&col, &new, &bin, &sb.options()).expect("undo new");
    assert_eq!(read(&col, "a.yml"), mine);
    assert_eq!(read(&col, "new.yml"), b"new\n");
}

#[test]
fn undo_leaves_a_restored_copy_edited_since() {
    let sb = Sandbox::new();
    let (_repo, col) = committed(&sb);
    write(&col, "a.yml", "mine\n");
    let bin = FakeBin::new();
    let done = discard(&col, &["a.yml"], &bin, &sb.options()).expect("discards");
    write(&col, "a.yml", "edited after\n");
    let got = undo_discard(&col, &done, &bin, &sb.options());
    assert!(matches!(got, Err(DiscardError::Changed(_))), "{got:?}");
    assert_eq!(read(&col, "a.yml"), b"edited after\n");
    assert_eq!(
        bin.held(1),
        b"mine\n",
        "the trashed copy stays in the trash"
    );
}

#[test]
fn undo_waits_for_the_repository_lock() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    write(&col, "a.yml", "mine\n");
    let bin = FakeBin::new();
    let done = discard(&col, &["a.yml"], &bin, &sb.options()).expect("discards");
    let lock = repo_lock(&repo, Duration::ZERO, &sb.options()).expect("free");
    let got = undo_discard(&col, &done, &bin, &sb.options());
    assert!(matches!(got, Err(DiscardError::Busy(_))), "{got:?}");
    assert_eq!(read(&col, "a.yml"), b"a\n");
    drop(lock);
}

#[test]
fn a_path_leaving_the_collection_is_refused_and_nothing_is_touched() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    write(&repo, "other/o.txt", "changed\n");
    let bin = FakeBin::new();
    let outside = repo.join("other/o.txt");
    for rel in [
        Path::new("../other/o.txt"),
        outside.as_path(),
        Path::new(""),
    ] {
        let got = discard(&col, &[rel], &bin, &sb.options());
        assert!(
            matches!(got, Err(DiscardError::Git(GitError::Malformed(_)))),
            "{rel:?}: {got:?}"
        );
    }
    // A path inside the collection that git lists no change for is refused too.
    let got = discard(&col, &["b.yml"], &bin, &sb.options());
    assert!(matches!(got, Err(DiscardError::Unchanged(_))), "{got:?}");
    assert_eq!(fs::read(&outside).unwrap(), b"changed\n");
    assert_eq!(bin.len(), 0);
}

#[cfg(unix)]
#[test]
fn a_symlink_is_never_followed_out_of_the_collection() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    write(&repo, "outside/x.yml", "outside\n");
    std::os::unix::fs::symlink(repo.join("outside"), col.join("link")).unwrap();
    let bin = FakeBin::new();
    // Git sees the link, not what lies behind it, so a path through it is not a change here.
    let got = discard(&col, &["link/x.yml"], &bin, &sb.options());
    assert!(
        matches!(got, Err(DiscardError::Git(GitError::Malformed(_)))),
        "{got:?}"
    );
    assert_eq!(bin.len(), 0);
    // Discarding the untracked link trashes the link itself.
    discard(&col, &["link"], &bin, &sb.options()).expect("discards the link");
    assert!(col.join("link").symlink_metadata().is_err());
    assert_eq!(
        fs::read(repo.join("outside/x.yml")).unwrap(),
        b"outside\n",
        "the target is untouched"
    );
}

#[test]
fn a_restore_the_trash_cannot_do_leaves_gits_copy_in_place() {
    for fail in [(|| TrashError::Missing) as fn() -> TrashError, || {
        TrashError::RestoreUnsupported
    }] {
        let sb = Sandbox::new();
        let (_repo, col) = committed(&sb);
        write(&col, "a.yml", "mine\n");
        let mut bin = FakeBin::new();
        let done = discard(&col, &["a.yml"], &bin, &sb.options()).expect("discards");
        bin.restore_fails = Some(fail);
        let got = undo_discard(&col, &done, &bin, &sb.options());
        assert!(matches!(got, Err(DiscardError::Trash { .. })), "{got:?}");
        assert_eq!(read(&col, "a.yml"), b"a\n", "the path is never left empty");
        assert_eq!(bin.held(1), b"mine\n");
        let names: Vec<_> = fs::read_dir(&col)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names.len(), 3, "no copy is left aside: {names:?}");
    }
}

#[test]
fn dropping_staged_content_nothing_else_holds_is_not_undoable() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    // MM: the staged version differs from the file on disk.
    write(&col, "a.yml", "staged\n");
    sb.git(&repo, &["add", "col/a.yml"]);
    write(&col, "a.yml", "mine\n");
    // MD: a staged change whose file is gone.
    write(&col, "b.yml", "staged b\n");
    sb.git(&repo, &["add", "col/b.yml"]);
    fs::remove_file(col.join("b.yml")).unwrap();
    // AD: a new file staged, then gone.
    write(&col, "new.yml", "new\n");
    sb.git(&repo, &["add", "col/new.yml"]);
    fs::remove_file(col.join("new.yml")).unwrap();
    let bin = FakeBin::new();
    for rel in ["a.yml", "b.yml", "new.yml"] {
        let done = discard(&col, &[rel], &bin, &sb.options()).expect(rel);
        assert!(!done.undoable(), "{rel}");
        let got = undo_discard(&col, &done, &bin, &sb.options());
        assert!(
            matches!(got, Err(DiscardError::CannotUndo)),
            "{rel}: {got:?}"
        );
    }
    assert_eq!(read(&col, "a.yml"), b"a\n");
    assert_eq!(read(&col, "b.yml"), b"b\n");
    assert!(!col.join("new.yml").exists());
}

#[test]
fn a_trash_refusing_midway_through_a_rename_leaves_the_worktree_as_it_was() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    sb.git(&repo, &["mv", "col/c.yml", "col/c2.yml"]);
    write(&col, "c.yml", "recreated\n");
    let before = sb.git(&repo, &["status", "--porcelain"]);
    let bin = FakeBin {
        refuse_from: Some(2),
        ..FakeBin::new()
    };
    let got = discard(&col, &["c2.yml"], &bin, &sb.options());
    assert!(matches!(got, Err(DiscardError::Trash { .. })), "{got:?}");
    assert_eq!(read(&col, "c2.yml"), b"c\n");
    assert_eq!(read(&col, "c.yml"), b"recreated\n");
    assert_eq!(bin.len(), 0);
    assert_eq!(sb.git(&repo, &["status", "--porcelain"]), before);
}

// Discard has its own way to finish without a trash, so it gets the reason and no advice.
#[test]
fn a_file_the_trash_refuses_keeps_its_changes_and_the_error_gives_only_the_reason() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    write(&col, "a.yml", "mine\n");
    let before = sb.git(&repo, &["status", "--porcelain"]);
    let err = discard(&col, &["a.yml"], &NoBinHere, &sb.options()).expect_err("refused");
    assert_eq!(
        err.to_string(),
        "the trash could not take a.yml: there is no Recycle Bin for this location"
    );
    assert_eq!(read(&col, "a.yml"), b"mine\n");
    assert_eq!(sb.git(&repo, &["status", "--porcelain"]), before);
}

#[test]
fn a_git_restore_that_fails_after_the_trash_took_the_file_puts_it_back() {
    let sb = Sandbox::new();
    let (repo, col) = committed(&sb);
    let mine: &[u8] = b"mine\r\n\xff";
    fs::write(col.join("a.yml"), mine).unwrap();
    fs::write(repo.join(".git/index.lock"), "").unwrap();
    let bin = FakeBin::new();
    let got = discard(&col, &["a.yml"], &bin, &sb.options());
    assert!(got.is_err(), "{got:?}");
    assert_eq!(read(&col, "a.yml"), mine);
    assert_eq!(bin.len(), 0);
}

#[test]
fn an_untracked_folder_is_refused() {
    let sb = Sandbox::new();
    let (_repo, col) = committed(&sb);
    sb.git(&col, &["init", "-q", "nested"]);
    write(&col, "nested/x.yml", "x\n");
    let bin = FakeBin::new();
    let got = discard(&col, &["nested"], &bin, &sb.options());
    assert!(
        matches!(got, Err(DiscardError::Git(GitError::Malformed(_)))),
        "{got:?}"
    );
    assert_eq!(read(&col, "nested/x.yml"), b"x\n");
    assert_eq!(bin.len(), 0);
}

/// A trash that, at the end of its call number `at`, puts a link to `outside` in the place of the
/// collection's folder `f`, whose own files wait in `kept`. A discard first asks whether the trash
/// is there, which is after its wait for the repository lock.
#[cfg(unix)]
#[derive(Debug)]
struct Swapping {
    bin: FakeBin,
    col: PathBuf,
    outside: PathBuf,
    calls: Mutex<u32>,
    at: u32,
}

#[cfg(unix)]
impl Swapping {
    fn call<T>(&self, answer: T) -> T {
        let mut calls = self.calls.lock().expect("lock");
        *calls += 1;
        if *calls == self.at {
            self.swap();
        }
        answer
    }
    fn swap(&self) {
        fs::rename(self.col.join("f"), self.col.join("kept")).expect("set aside");
        std::os::unix::fs::symlink(&self.outside, self.col.join("f")).expect("symlink");
    }
}

#[cfg(unix)]
impl Trash for Swapping {
    fn available(&self) -> bool {
        self.call(true)
    }
    fn trash(&self, path: &Path) -> Result<TrashHandle, TrashError> {
        self.call(self.bin.trash(path))
    }
    fn restore(&self, handle: &TrashHandle) -> Result<(), TrashError> {
        self.call(self.bin.restore(handle))
    }
}

#[cfg(unix)]
const FILES: [&str; 2] = ["f/a.yml", "f/b.yml"];

/// `f/a.yml` and `f/b.yml` changed in the collection, and a folder outside whose files read as
/// git's own, so that only the link tells them apart.
#[cfg(unix)]
fn two_changed(sb: &Sandbox, at: u32) -> (PathBuf, Swapping, TempDir) {
    let repo = sb.repo("r");
    let outside = TempDir::new().expect("tempdir");
    for name in ["a", "b"] {
        write(&repo, &format!("col/f/{name}.yml"), &format!("{name}\n"));
        write(outside.path(), &format!("{name}.yml"), &format!("{name}\n"));
    }
    sb.commit_all(&repo, "base");
    let col = repo.join("col");
    for file in FILES {
        write(&col, file, "mine\n");
    }
    let bin = Swapping {
        bin: FakeBin::new(),
        col: col.clone(),
        outside: outside.path().to_path_buf(),
        calls: Mutex::new(0),
        at,
    };
    (col, bin, outside)
}

#[cfg(unix)]
#[track_caller]
fn assert_whole(outside: &TempDir) {
    let entries = fs::read_dir(outside.path()).expect("read_dir");
    let mut names: Vec<_> = entries.map(|e| e.expect("entry").file_name()).collect();
    names.sort();
    assert_eq!(names, ["a.yml", "b.yml"], "nothing came or went");
    assert_eq!(read(outside.path(), "a.yml"), b"a\n");
    assert_eq!(read(outside.path(), "b.yml"), b"b\n");
}

#[cfg(unix)]
#[test]
fn a_folder_swapped_during_the_wait_for_the_lock_is_refused() {
    let sb = Sandbox::new();
    let (col, bin, outside) = two_changed(&sb, 1);
    let done = discard(&col, &FILES, &bin, &sb.options());
    assert_whole(&outside);
    let err = done.expect_err("refused").to_string();
    assert!(err.contains("f/a.yml is behind a symbolic link"), "{err}");
    assert_eq!(bin.bin.len(), 0);
    assert_eq!(read(&col, "kept/a.yml"), b"mine\n");
}

#[cfg(unix)]
#[test]
fn a_folder_swapped_after_the_first_file_leaves_that_one_in_the_trash() {
    let sb = Sandbox::new();
    let (col, bin, outside) = two_changed(&sb, 2);
    let done = discard(&col, &FILES, &bin, &sb.options());
    assert_whole(&outside);
    let err = done.expect_err("refused");
    let DiscardError::Stranded { paths, cause } = &err else {
        panic!("{err:?}")
    };
    assert_eq!(paths, &[PathBuf::from("f/a.yml")]);
    assert!(
        cause.contains("f/b.yml is behind a symbolic link"),
        "{cause}"
    );
    assert_eq!(bin.bin.held(1), b"mine\n");
    assert_eq!(read(&col, "kept/b.yml"), b"mine\n");
}

// The outside files read as what the discard left, so nothing but the link can stop the undo.
#[cfg(unix)]
#[test]
fn an_undo_behind_a_swapped_folder_moves_nothing() {
    let sb = Sandbox::new();
    let (col, bin, outside) = two_changed(&sb, 0);
    let done = discard(&col, &FILES, &bin, &sb.options()).expect("discards");
    bin.swap();
    let undone = undo_discard(&col, &done, &bin, &sb.options());
    assert_whole(&outside);
    let err = undone.expect_err("refused").to_string();
    assert!(err.contains("f/a.yml is behind a symbolic link"), "{err}");
    assert_eq!(bin.bin.len(), 2, "both are still in the trash");
}

#[cfg(unix)]
#[test]
fn an_undo_stops_when_the_folder_is_swapped_after_the_first_file() {
    let sb = Sandbox::new();
    // The question, two files into the trash, and the first one back.
    let (col, bin, outside) = two_changed(&sb, 4);
    let done = discard(&col, &FILES, &bin, &sb.options()).expect("discards");
    let undone = undo_discard(&col, &done, &bin, &sb.options());
    assert_whole(&outside);
    let err = undone.expect_err("refused").to_string();
    assert!(err.contains("f/a.yml is behind a symbolic link"), "{err}");
    assert_eq!(read(&col, "kept/a.yml"), b"mine\n", "the first is back");
    assert_eq!(bin.bin.held(2), b"mine\n", "the second is kept");
}

// The outside folder has no `a.yml`, so the name looks free and only the link says it is not.
#[cfg(unix)]
#[test]
fn a_trashed_file_never_comes_back_through_a_swapped_folder() {
    let sb = Sandbox::new();
    let (col, bin, outside) = two_changed(&sb, 2);
    fs::remove_file(outside.path().join("a.yml")).expect("removed");
    let done = discard(&col, &FILES, &bin, &sb.options());
    assert!(!outside.path().join("a.yml").exists(), "nothing came");
    assert_eq!(read(outside.path(), "b.yml"), b"b\n");
    let err = done.expect_err("refused");
    assert!(matches!(err, DiscardError::Stranded { .. }), "{err:?}");
    assert_eq!(bin.bin.held(1), b"mine\n");
}

// `x.yml` lies beside the folder, so its own way back is fine and the swap shows at the next file.
#[cfg(unix)]
#[test]
fn an_undo_looks_again_before_it_sets_the_next_file_aside() {
    let sb = Sandbox::new();
    // The question, two files into the trash, and `x.yml` back.
    let (col, bin, outside) = two_changed(&sb, 4);
    write(&col, "x.yml", "new\n");
    let done = discard(&col, &["x.yml", "f/a.yml"], &bin, &sb.options()).expect("discards");
    let undone = undo_discard(&col, &done, &bin, &sb.options());
    assert_whole(&outside);
    let err = undone.expect_err("refused").to_string();
    assert!(err.contains("f/a.yml is behind a symbolic link"), "{err}");
    assert_eq!(read(&col, "x.yml"), b"new\n", "the first is back");
    assert_eq!(bin.bin.held(2), b"mine\n", "the second is kept");
}

#[cfg(unix)]
#[test]
fn an_undo_never_removes_gits_copy_through_a_swapped_folder() {
    let sb = Sandbox::new();
    // The question, `x.yml` into the trash, and `x.yml` back; `f/a.yml` was deleted already.
    let (col, bin, outside) = two_changed(&sb, 3);
    write(&col, "x.yml", "new\n");
    fs::remove_file(col.join("f/a.yml")).expect("removed");
    let done = discard(&col, &["x.yml", "f/a.yml"], &bin, &sb.options()).expect("discards");
    let undone = undo_discard(&col, &done, &bin, &sb.options());
    assert_whole(&outside);
    let err = undone.expect_err("refused").to_string();
    assert!(err.contains("f/a.yml is behind a symbolic link"), "{err}");
    assert_eq!(read(&col, "kept/a.yml"), b"a\n", "git's copy stays");
}

// Git would put a real folder in the place of the link to bring the files back.
#[cfg(unix)]
#[test]
fn a_folder_swapped_after_the_last_file_stops_git() {
    let sb = Sandbox::new();
    let (col, bin, outside) = two_changed(&sb, 3);
    let done = discard(&col, &FILES, &bin, &sb.options());
    assert_whole(&outside);
    let link = col.join("f").symlink_metadata().expect("still there");
    assert!(link.file_type().is_symlink(), "the link stays");
    let err = done.expect_err("refused");
    let DiscardError::Stranded { paths, cause } = &err else {
        panic!("{err:?}")
    };
    assert_eq!(paths, &FILES.map(PathBuf::from));
    assert!(
        cause.contains("f/a.yml is behind a symbolic link"),
        "{cause}"
    );
    assert_eq!(bin.bin.held(1), b"mine\n");
    assert_eq!(bin.bin.held(2), b"mine\n");
}

// `x.yml` comes first and lies beside the folder, so only a look at every file keeps it back.
#[cfg(unix)]
#[test]
fn an_undo_looks_at_every_file_before_the_first_moves() {
    let sb = Sandbox::new();
    let (col, bin, outside) = two_changed(&sb, 0);
    write(&col, "x.yml", "new\n");
    let done = discard(&col, &["x.yml", "f/a.yml"], &bin, &sb.options()).expect("discards");
    bin.swap();
    let undone = undo_discard(&col, &done, &bin, &sb.options());
    assert_whole(&outside);
    assert!(
        matches!(undone, Err(DiscardError::Git(GitError::Malformed(_)))),
        "{undone:?}"
    );
    assert_eq!(bin.bin.len(), 2, "both are still in the trash");
    assert!(!col.join("x.yml").exists());
}

#[cfg(unix)]
#[test]
fn an_undo_that_stops_names_what_is_in_the_trash_and_what_was_set_aside() {
    let sb = Sandbox::new();
    // The question, two files into the trash, and the first one back.
    let (col, bin, _outside) = two_changed(&sb, 4);
    let done = discard(&col, &FILES, &bin, &sb.options()).expect("discards");
    let err = undo_discard(&col, &done, &bin, &sb.options()).expect_err("refused");
    let DiscardError::Stranded { paths, .. } = &err else {
        panic!("{err:?}")
    };
    assert_eq!(paths, &[PathBuf::from("f/b.yml")], "the first is back");
    let aside = set_aside(&col.join("kept"));
    assert_eq!(read(&col.join("kept"), &aside), b"a\n");
    assert!(err.to_string().contains(&aside), "{err}");
}

/// The name of the one copy an undo left set aside in `dir`.
#[track_caller]
fn set_aside(dir: &Path) -> String {
    let names = fs::read_dir(dir).expect("read_dir");
    let mut names: Vec<String> = names
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .filter(|name| name.contains(".undo-"))
        .collect();
    assert_eq!(names.len(), 1, "{names:?}");
    names.remove(0)
}

/// A trash during whose restores another program writes `text` to `file`, and an edit through
/// `open` if it holds a file, and whose restores fail from number `fail_from` on, counted from 1.
#[derive(Debug)]
struct Meddled {
    bin: FakeBin,
    file: PathBuf,
    text: &'static str,
    fail_from: u32,
    error: fn() -> TrashError,
    restores: Mutex<u32>,
    open: Mutex<Option<fs::File>>,
}

impl Meddled {
    fn new(file: PathBuf, text: &'static str, fail_from: u32) -> Meddled {
        Meddled {
            bin: FakeBin::new(),
            file,
            text,
            fail_from,
            error: || TrashError::Failed("no way back".into()),
            restores: Mutex::new(0),
            open: Mutex::new(None),
        }
    }
    /// Opens `path` as a program does that saves into the file it has open.
    fn hold(&self, path: &Path) {
        let file = fs::OpenOptions::new().write(true).open(path);
        *self.open.lock().expect("lock") = Some(file.expect("open"));
    }
}

impl Trash for Meddled {
    fn available(&self) -> bool {
        self.bin.available()
    }
    fn trash(&self, path: &Path) -> Result<TrashHandle, TrashError> {
        self.bin.trash(path)
    }
    fn restore(&self, handle: &TrashHandle) -> Result<(), TrashError> {
        fs::write(&self.file, self.text).expect("written");
        if let Some(open) = self.open.lock().expect("lock").as_mut() {
            open.write_all(b"edited\n").expect("saved");
        }
        let mut restores = self.restores.lock().expect("lock");
        *restores += 1;
        if *restores >= self.fail_from {
            return Err((self.error)());
        }
        self.bin.restore(handle)
    }
}

const NEVER: u32 = u32::MAX;

#[test]
fn an_edit_made_during_an_undo_is_not_set_aside() {
    let sb = Sandbox::new();
    let (_repo, col) = committed(&sb);
    write(&col, "x.yml", "new\n");
    write(&col, "a.yml", "mine\n");
    let bin = Meddled::new(col.join("a.yml"), "edited\n", NEVER);
    let done = discard(&col, &["x.yml", "a.yml"], &bin, &sb.options()).expect("discards");
    let got = undo_discard(&col, &done, &bin, &sb.options());
    assert_eq!(read(&col, "a.yml"), b"edited\n");
    assert_eq!(read(&col, "x.yml"), b"new\n", "the first is back");
    assert_eq!(
        got.expect_err("refused").to_string(),
        "a.yml changed after the discard, so it was left as it is; \
         your version of a.yml is still in the trash"
    );
    assert_eq!(bin.bin.held(2), b"mine\n");
}

#[test]
fn an_edit_to_a_file_that_was_gone_is_not_removed_by_the_undo() {
    let sb = Sandbox::new();
    let (_repo, col) = committed(&sb);
    write(&col, "x.yml", "new\n");
    fs::remove_file(col.join("a.yml")).expect("removed");
    let bin = Meddled::new(col.join("a.yml"), "edited\n", NEVER);
    let done = discard(&col, &["x.yml", "a.yml"], &bin, &sb.options()).expect("discards");
    let got = undo_discard(&col, &done, &bin, &sb.options());
    assert_eq!(read(&col, "a.yml"), b"edited\n");
    // Nothing is left in the trash, so the message does not speak of it.
    assert_eq!(
        got.expect_err("refused").to_string(),
        "a.yml changed after the discard, so it was left as it is"
    );
}

#[test]
fn a_file_written_where_the_trash_failed_stays() {
    let sb = Sandbox::new();
    let (_repo, col) = committed(&sb);
    write(&col, "a.yml", "mine\n");
    let bin = Meddled::new(col.join("a.yml"), "theirs\n", 1);
    let done = discard(&col, &["a.yml"], &bin, &sb.options()).expect("discards");
    let got = undo_discard(&col, &done, &bin, &sb.options());
    assert_eq!(read(&col, "a.yml"), b"theirs\n");
    let aside = set_aside(&col);
    assert_eq!(read(&col, &aside), b"a\n");
    assert_eq!(
        got.expect_err("refused").to_string(),
        format!(
            "the trash could not give back a.yml: no way back; the committed version of a.yml \
             was set aside as {aside}; your version of a.yml is still in the trash"
        )
    );
    assert_eq!(bin.bin.held(1), b"mine\n");
}

// A trash that fails across file systems leaves an empty file at the name.
#[test]
fn an_empty_file_left_by_the_trash_gives_way_to_gits_copy() {
    let sb = Sandbox::new();
    let (_repo, col) = committed(&sb);
    write(&col, "a.yml", "mine\n");
    let bin = Meddled::new(col.join("a.yml"), "", 1);
    let done = discard(&col, &["a.yml"], &bin, &sb.options()).expect("discards");
    let got = undo_discard(&col, &done, &bin, &sb.options());
    assert_eq!(read(&col, "a.yml"), b"a\n");
    assert_eq!(
        got.expect_err("refused").to_string(),
        "the trash could not give back a.yml: no way back"
    );
    assert_eq!(fs::read_dir(&col).expect("read_dir").count(), 3);
}

#[test]
fn a_version_gone_from_the_trash_is_not_said_to_be_there() {
    let sb = Sandbox::new();
    let (_repo, col) = committed(&sb);
    for name in ["a.yml", "b.yml", "c.yml"] {
        write(&col, name, "mine\n");
    }
    let bin = Meddled {
        error: || TrashError::Missing,
        ..Meddled::new(col.join("other.txt"), "", 2)
    };
    let paths = ["a.yml", "b.yml", "c.yml"];
    let done = discard(&col, &paths, &bin, &sb.options()).expect("discards");
    let got = undo_discard(&col, &done, &bin, &sb.options());
    assert_eq!(read(&col, "a.yml"), b"mine\n");
    assert_eq!(read(&col, "b.yml"), b"b\n");
    assert_eq!(
        got.expect_err("refused").to_string(),
        "the trash could not give back b.yml: it is no longer in the trash; \
         your version of c.yml is still in the trash"
    );
}

#[test]
fn an_edit_saved_into_gits_copy_during_an_undo_is_kept_and_named() {
    let sb = Sandbox::new();
    let (_repo, col) = committed(&sb);
    write(&col, "a.yml", "mine\n");
    let bin = Meddled::new(col.join("other.txt"), "", NEVER);
    let done = discard(&col, &["a.yml"], &bin, &sb.options()).expect("discards");
    bin.hold(&col.join("a.yml"));
    let got = undo_discard(&col, &done, &bin, &sb.options());
    assert_eq!(read(&col, "a.yml"), b"mine\n");
    let aside = set_aside(&col);
    assert_eq!(read(&col, &aside), b"edited\n");
    assert_eq!(
        got.expect_err("stops").to_string(),
        format!("a.yml is back as it was before the discard; an edit made meanwhile is in {aside}")
    );
}

#[test]
fn an_edit_in_gits_copy_is_named_when_the_trash_failed_too() {
    let sb = Sandbox::new();
    let (_repo, col) = committed(&sb);
    write(&col, "a.yml", "mine\n");
    let bin = Meddled::new(col.join("a.yml"), "theirs\n", 1);
    let done = discard(&col, &["a.yml"], &bin, &sb.options()).expect("discards");
    bin.hold(&col.join("a.yml"));
    let got = undo_discard(&col, &done, &bin, &sb.options());
    assert_eq!(read(&col, "a.yml"), b"theirs\n");
    let aside = set_aside(&col);
    assert_eq!(read(&col, &aside), b"edited\n");
    assert_eq!(
        got.expect_err("refused").to_string(),
        format!(
            "the trash could not give back a.yml: no way back; an edit made meanwhile is in \
             {aside}; your version of a.yml is still in the trash"
        )
    );
}
