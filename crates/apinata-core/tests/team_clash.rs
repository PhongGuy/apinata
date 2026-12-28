//! Settling a team clash acts on the file of that exact name or on nothing, and a refusal keeps
//! the file, the saved side and the mark.

use crate::tree_support::{ROOT, exists, ignores_case, link, listing, respell};

use apinata_core::team::{ClashError, ConflictCopies};
use apinata_core::{Trash, TrashError, TrashHandle};
use std::ffi::OsString;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use tempfile::TempDir;

/// A trash that moves what it is given into its own directory.
#[derive(Debug)]
struct Bin(TempDir);

impl Bin {
    fn new() -> Bin {
        Bin(TempDir::new().expect("tempdir"))
    }
    fn len(&self) -> usize {
        fs::read_dir(self.0.path()).expect("read_dir").count()
    }
}

impl Trash for Bin {
    fn available(&self) -> bool {
        true
    }
    fn trash(&self, path: &Path) -> Result<TrashHandle, TrashError> {
        let id = OsString::from(format!("item{}", self.len()));
        fs::rename(path, self.0.path().join(&id)).map_err(|e| TrashError::Failed(e.to_string()))?;
        Ok(TrashHandle::new(path.to_path_buf(), id))
    }
    fn restore(&self, _: &TrashHandle) -> Result<(), TrashError> {
        Err(TrashError::RestoreUnsupported)
    }
}

type Reason = fn(String) -> TrashError;

/// A trash that takes nothing and says so with this error.
#[derive(Debug)]
struct Refuses(Reason);

impl Trash for Refuses {
    fn available(&self) -> bool {
        true
    }
    fn trash(&self, _: &Path) -> Result<TrashHandle, TrashError> {
        Err(self.0("it is full".into()))
    }
    fn restore(&self, _: &TrashHandle) -> Result<(), TrashError> {
        Err(TrashError::RestoreUnsupported)
    }
}

/// A collection with `files`, each holding "theirs", and an empty store of saved sides.
struct Clash {
    dir: TempDir,
    kept: TempDir,
    copies: ConflictCopies,
}

impl Clash {
    fn new(files: &[&str]) -> Clash {
        let (dir, kept) = (
            TempDir::new().expect("tempdir"),
            TempDir::new().expect("tempdir"),
        );
        put(dir.path(), "opencollection.yml", ROOT);
        for rel in files {
            put(dir.path(), rel, "theirs");
        }
        let copies = ConflictCopies::new(kept.path().join("b1"));
        Clash { dir, kept, copies }
    }

    /// Marks `rel` as deleted here.
    fn deleted(self, rel: &str) -> Clash {
        put(&self.copies.marks_dir(), rel, "");
        self
    }

    fn delete(&self, rel: &str, bin: Option<&dyn Trash>) -> Result<(), ClashError> {
        self.copies.delete_again(self.dir.path(), rel, bin)
    }

    /// Saves "mine" for `rel`.
    fn saved(self, rel: &str) -> Clash {
        put(self.copies.dir(), rel, "mine");
        self
    }

    fn use_mine(&self, rel: &str) -> Result<(), ClashError> {
        self.copies.use_mine(self.dir.path(), rel)
    }

    fn read(&self, rel: &str) -> String {
        fs::read_to_string(self.dir.path().join(rel)).expect("read")
    }

    /// Puts mine in place at `rel`, which is refused as `want` says and changes nothing.
    #[track_caller]
    fn refuses_mine(&self, rel: &str, want: fn(&ClashError) -> bool) {
        let before = self.all();
        let refused = self.use_mine(rel).expect_err("refused");
        assert!(want(&refused), "{rel}: {refused:?}");
        assert_eq!(self.all(), before, "{rel}");
    }

    /// Everything in the collection and in the store of saved sides.
    fn all(&self) -> [Vec<(String, String)>; 2] {
        [listing(self.dir.path()), listing(self.kept.path())]
    }

    /// Deletes `rel` into a trash and for good; both are refused as `want` says, and nothing
    /// changes.
    #[track_caller]
    fn refuses_delete(&self, rel: &str, want: fn(&ClashError) -> bool) {
        let (bin, before) = (Bin::new(), self.all());
        for bin in [Some(&bin as &dyn Trash), None] {
            let refused = self.delete(rel, bin).expect_err("refused");
            assert!(want(&refused), "{rel}: {refused:?}");
        }
        assert_eq!(self.all(), before, "{rel}");
        assert_eq!(bin.len(), 0, "{rel}");
    }
}

/// Settles `a.txt` both ways while the folder of the collection is not there; every answer fails on
/// that folder, which stays as it is, and keeps the saved side and the mark.
#[track_caller]
fn refuses_without_a_collection(c: &Clash) {
    let (root, bin, kept) = (c.dir.path(), Bin::new(), listing(c.kept.path()));
    let there = || fs::symlink_metadata(root).map(|meta| meta.is_dir()).ok();
    let before = there();
    for answer in [
        c.delete("a.txt", Some(&bin)),
        c.delete("a.txt", None),
        c.use_mine("a.txt"),
    ] {
        assert!(
            matches!(&answer, Err(ClashError::Io { path, .. }) if path == root),
            "{answer:?}"
        );
    }
    assert_eq!(there(), before, "the folder is not made again");
    assert_eq!(listing(c.kept.path()), kept);
}

fn put(dir: &Path, rel: &str, text: &str) {
    let path = dir.join(rel);
    fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    fs::write(path, text).expect("write");
}

#[test]
fn delete_again_takes_the_file_and_the_mark() {
    let c = Clash::new(&["a.txt", "f/b.txt"])
        .deleted("a.txt")
        .deleted("f/b.txt");
    let bin = Bin::new();
    c.delete("a.txt", Some(&bin)).expect("trashed");
    assert!(!exists(&c.dir, "a.txt"));
    assert_eq!(bin.len(), 1);
    c.delete("f/b.txt", None).expect("deleted for good");
    assert!(!exists(&c.dir, "f/b.txt"));
    assert_eq!(bin.len(), 1, "without a trash nothing goes there");
    assert!(c.copies.deleted().expect("lists").is_empty());
}

#[test]
fn delete_again_of_a_file_that_is_gone_only_forgets_the_mark() {
    let c = Clash::new(&[]).deleted("a.txt").deleted("f/b.txt");
    let bin = Bin::new();
    c.delete("a.txt", Some(&bin)).expect("nothing to delete");
    c.delete("f/b.txt", None).expect("nothing to delete");
    assert_eq!(bin.len(), 0);
    assert!(c.copies.deleted().expect("lists").is_empty());
}

#[test]
fn a_trash_that_takes_nothing_never_leads_to_a_delete_for_good() {
    let c = Clash::new(&["a.txt"]).deleted("a.txt");
    let before = c.all();
    let refusals: [(Reason, &str); 3] = [
        (TrashError::CannotHold, "it is full"),
        (TrashError::Refused, "it is full"),
        (
            TrashError::Unavailable,
            "the trash is not available: it is full",
        ),
    ];
    for (error, text) in refusals {
        let refused = c.delete("a.txt", Some(&Refuses(error)));
        assert!(
            matches!(&refused, Err(ClashError::TrashCannotHold { why }) if why == text),
            "{refused:?}"
        );
        assert_eq!(c.all(), before);
    }
    // This one may have moved the file first, so it is not a refusal.
    let failed = c.delete("a.txt", Some(&Refuses(TrashError::Failed)));
    assert!(
        matches!(&failed, Err(ClashError::Trash { message }) if message == "it is full"),
        "{failed:?}"
    );
    assert_eq!(c.all(), before);
}

#[test]
fn delete_again_never_takes_a_file_that_is_spelled_differently_now() {
    let c = Clash::new(&["notes.txt", "sub/n.txt"])
        .deleted("notes.txt")
        .deleted("sub/n.txt");
    if !ignores_case(&c.dir) {
        return;
    }
    respell(&c.dir, "notes.txt", "Notes.txt");
    respell(&c.dir, "sub", "Sub");
    for rel in ["notes.txt", "sub/n.txt"] {
        c.refuses_delete(rel, |e| matches!(e, ClashError::Renamed));
    }
    // Renamed back, the same answer works.
    respell(&c.dir, "Notes.txt", "notes.txt");
    c.delete("notes.txt", None).expect("deleted");
    assert!(!exists(&c.dir, "Notes.txt"));
}

#[test]
fn delete_again_never_follows_a_link_or_takes_a_folder() {
    let out = TempDir::new().expect("tempdir");
    put(out.path(), "n.txt", "outside");
    let c = Clash::new(&["folder/x.txt", "file"])
        .deleted("l.txt")
        .deleted("l/n.txt");
    link(&out.path().join("n.txt"), &c.dir.path().join("l.txt"));
    link(out.path(), &c.dir.path().join("l"));
    let outside = listing(out.path());
    for rel in ["l.txt", "l/n.txt"] {
        c.refuses_delete(rel, |e| matches!(e, ClashError::Linked));
    }
    for rel in ["folder", "file/n.txt"] {
        c.refuses_delete(rel, |e| matches!(e, ClashError::NotAFile));
    }
    assert_eq!(listing(out.path()), outside);
}

#[test]
fn settings_are_deleted_in_any_spelling_since_a_collection_reads_them_so() {
    let c = Clash::new(&["f/folder.yml"]).deleted("f/folder.yml");
    if !ignores_case(&c.dir) {
        return;
    }
    respell(&c.dir, "f/folder.yml", "f/Folder.yml");
    c.delete("f/folder.yml", None).expect("deleted");
    assert!(!exists(&c.dir, "f/Folder.yml"));
}

#[test]
fn a_path_that_leaves_the_collection_is_refused() {
    let c = Clash::new(&["a.txt"]);
    let bad = |e: &ClashError| matches!(e, ClashError::Io { source, .. } if source.kind() == ErrorKind::InvalidInput);
    for rel in ["../a.txt", "/a.txt", "f/../a.txt", ""] {
        c.refuses_delete(rel, bad);
    }
}

#[test]
fn a_collection_that_is_gone_keeps_the_saved_side_and_the_mark() {
    let c = Clash::new(&["a.txt"]).saved("a.txt").deleted("a.txt");
    fs::remove_dir_all(c.dir.path()).expect("rm");
    refuses_without_a_collection(&c);
}

#[test]
fn a_file_in_the_place_of_the_collection_keeps_the_saved_side_and_the_mark() {
    let c = Clash::new(&["a.txt"]).saved("a.txt").deleted("a.txt");
    fs::remove_dir_all(c.dir.path()).expect("rm");
    fs::write(c.dir.path(), "a file").expect("write");
    refuses_without_a_collection(&c);
    fs::remove_file(c.dir.path()).expect("still the file");
}

#[test]
fn delete_again_without_a_mark_leaves_the_file() {
    let c = Clash::new(&["a.txt", "b.txt"]).deleted("b.txt");
    c.refuses_delete(
        "a.txt",
        |e| matches!(e, ClashError::Io { source, .. } if source.kind() == ErrorKind::NotFound),
    );
}

#[test]
fn a_mark_whose_folder_is_spelled_differently_is_still_the_mark() {
    let c = Clash::new(&["F/a.txt"]).deleted("f/a.txt");
    if !ignores_case(&c.dir) {
        return;
    }
    let bin = Bin::new();
    c.delete("F/a.txt", Some(&bin)).expect("trashed");
    assert!(!exists(&c.dir, "F/a.txt"));
    assert_eq!(bin.len(), 1);
    assert!(c.copies.deleted().expect("lists").is_empty());
}

#[test]
fn a_folder_in_the_place_of_the_mark_is_no_mark() {
    let c = Clash::new(&["a.txt"]).deleted("a.txt/x");
    c.refuses_delete(
        "a.txt",
        |e| matches!(e, ClashError::Io { source, .. } if source.kind() == ErrorKind::NotFound),
    );
}

#[cfg(windows)]
#[test]
fn a_name_windows_reads_as_another_is_refused() {
    let c = Clash::new(&["notes"]);
    for rel in ["notes.", "notes "] {
        c.refuses_delete(rel, |e| matches!(e, ClashError::UnsafeName));
    }
}

#[cfg(windows)]
#[test]
fn a_name_windows_takes_apart_is_refused() {
    let out = TempDir::new().expect("tempdir");
    let c = Clash::new(&["f/a.txt"]).saved("l/new.txt");
    link(out.path(), &c.dir.path().join("l"));
    let unsafe_name = |e: &ClashError| matches!(e, ClashError::UnsafeName);
    for rel in ["f\\a.txt", "l\\new.txt", "f/a.txt:s"] {
        c.refuses_delete(rel, unsafe_name);
    }
    c.refuses_mine("l\\new.txt", unsafe_name);
    assert!(
        listing(out.path()).is_empty(),
        "nothing goes through a link"
    );
}

#[test]
fn use_mine_puts_the_saved_side_in_place_and_drops_it() {
    let c = Clash::new(&["a.txt"])
        .saved("a.txt")
        .saved("new/deep/b.txt");
    for rel in ["a.txt", "new/deep/b.txt"] {
        c.use_mine(rel).expect("written");
        assert_eq!(c.read(rel), "mine", "{rel}");
    }
    assert!(c.copies.list().expect("lists").is_empty());
    let names: Vec<String> = listing(c.dir.path()).into_iter().map(|(n, _)| n).collect();
    let want = [
        "a.txt",
        "new",
        "new/deep",
        "new/deep/b.txt",
        "opencollection.yml",
    ];
    assert_eq!(names, want, "no temporary file stays");
}

#[test]
fn use_mine_never_writes_to_a_file_that_is_spelled_differently_now() {
    let c = Clash::new(&["notes.txt", "sub/n.txt"])
        .saved("notes.txt")
        .saved("sub/n.txt")
        .saved("sub/new.txt");
    if !ignores_case(&c.dir) {
        return;
    }
    respell(&c.dir, "notes.txt", "Notes.txt");
    respell(&c.dir, "sub", "Sub");
    for rel in ["notes.txt", "sub/n.txt", "sub/new.txt"] {
        c.refuses_mine(rel, |e| matches!(e, ClashError::Renamed));
    }
    respell(&c.dir, "Notes.txt", "notes.txt");
    c.use_mine("notes.txt").expect("written");
    assert_eq!(c.read("notes.txt"), "mine");
}

#[test]
fn use_mine_never_writes_through_a_link_or_over_a_folder() {
    let out = TempDir::new().expect("tempdir");
    put(out.path(), "n.txt", "outside");
    let c = Clash::new(&["folder/x.txt", "file"])
        .saved("l.txt")
        .saved("l/n.txt")
        .saved("l/new.txt")
        .saved("folder")
        .saved("file/n.txt");
    link(&out.path().join("n.txt"), &c.dir.path().join("l.txt"));
    link(out.path(), &c.dir.path().join("l"));
    let outside = listing(out.path());
    for rel in ["l.txt", "l/n.txt", "l/new.txt"] {
        c.refuses_mine(rel, |e| matches!(e, ClashError::Linked));
    }
    for rel in ["folder", "file/n.txt"] {
        c.refuses_mine(rel, |e| matches!(e, ClashError::NotAFile));
    }
    assert_eq!(listing(out.path()), outside);
}

#[test]
fn use_mine_without_a_saved_side_leaves_their_file() {
    let c = Clash::new(&["a.txt"]);
    c.refuses_mine(
        "a.txt",
        |e| matches!(e, ClashError::Io { source, .. } if source.kind() == ErrorKind::NotFound),
    );
}

#[test]
fn use_mine_that_cannot_write_keeps_the_saved_side() {
    let c = Clash::new(&["a.txt"]).saved("a.txt");
    // A folder has the name of the temporary file, so the write fails after every check.
    put(c.dir.path(), ".a.txt.apinata-tmp/x", "");
    c.refuses_mine("a.txt", |e| matches!(e, ClashError::Io { .. }));
}

#[test]
fn settings_are_written_in_any_spelling() {
    let c = Clash::new(&["f/folder.yml"]).saved("f/folder.yml");
    if !ignores_case(&c.dir) {
        return;
    }
    respell(&c.dir, "f/folder.yml", "f/Folder.yml");
    c.use_mine("f/folder.yml").expect("written");
    assert_eq!(c.read("f/folder.yml"), "mine");
    let count = fs::read_dir(c.dir.path().join("f")).expect("lists").count();
    assert_eq!(count, 1, "one settings file");
}

#[cfg(unix)]
#[test]
fn use_mine_keeps_the_mode_and_gives_a_new_file_the_usual_one() {
    use std::os::unix::fs::PermissionsExt as _;
    let c = Clash::new(&["run.sh", "plain.txt"])
        .saved("run.sh")
        .saved("new.txt");
    let at = |rel: &str| c.dir.path().join(rel);
    let mode = |rel: &str| fs::metadata(at(rel)).expect("meta").permissions().mode() & 0o777;
    fs::set_permissions(at("run.sh"), fs::Permissions::from_mode(0o750)).expect("chmod");
    c.use_mine("run.sh").expect("written");
    c.use_mine("new.txt").expect("written");
    assert_eq!(mode("run.sh"), 0o750);
    assert_eq!(mode("new.txt"), mode("plain.txt"));
}

/// Settles `meant` both ways while the disk has `there`, which differs only in case.
#[track_caller]
fn refuses_another_spelling(there: &str, meant: &str) {
    let c = Clash::new(&[there]).deleted(meant).saved(meant);
    if !ignores_case(&c.dir) {
        return;
    }
    c.refuses_delete(meant, |e| matches!(e, ClashError::Renamed));
    c.refuses_mine(meant, |e| matches!(e, ClashError::Renamed));
}

// A collection reads only a file as settings, never what lies in a folder called so.
#[test]
fn a_folder_called_as_settings_is_another_one_in_another_case() {
    refuses_another_spelling("Folder.yml/x.txt", "folder.yml/x.txt");
    refuses_another_spelling("f/Folder.yml/x", "f/folder.yml/x");
}

#[test]
fn a_folder_with_the_fixed_name_is_not_the_one_in_another_case() {
    refuses_another_spelling("folder.yml/x.txt", "Folder.yml/x.txt");
    refuses_another_spelling("f/folder.yml/x", "f/Folder.yml/x");
}

#[test]
fn an_environment_called_folder_is_another_one_in_another_case() {
    refuses_another_spelling("environments/Folder.yml", "environments/folder.yml");
    refuses_another_spelling("environments/folder.yml", "environments/Folder.yml");
}

// The root has no `folder.yml`, so there `Folder.yml` is a request.
#[test]
fn a_request_called_folder_in_the_root_is_another_file() {
    refuses_another_spelling("Folder.yml", "folder.yml");
}

// Nothing below `environments` is a folder of the tree, so none there has settings.
#[test]
fn a_folder_file_below_environments_is_another_one_in_another_case() {
    refuses_another_spelling("environments/sub/Folder.yml", "environments/sub/folder.yml");
    refuses_another_spelling("Environments/sub/Folder.yml", "Environments/sub/folder.yml");
}

// Only the environments in it are read whatever the spelling of the folder.
#[test]
fn another_file_in_the_environments_folder_is_another_one_in_another_case() {
    refuses_another_spelling("Environments/notes.txt", "environments/notes.txt");
}

#[test]
fn a_file_deeper_in_the_environments_folder_is_another_one_in_another_case() {
    refuses_another_spelling("Environments/sub/r.yml", "environments/sub/r.yml");
}

#[test]
fn a_file_with_another_ending_is_no_environment() {
    refuses_another_spelling("Environments/dev.YML", "environments/dev.YML");
}

#[test]
fn an_environment_is_settled_in_any_spelling_of_its_folder() {
    let (there, meant) = ("Environments/dev.yml", "environments/dev.yml");
    let c = Clash::new(&[there]).deleted(meant).saved(meant);
    if !ignores_case(&c.dir) {
        return;
    }
    c.use_mine(meant).expect("written");
    assert_eq!(c.read(there), "mine");
    c.delete(meant, None).expect("deleted");
    assert!(!exists(&c.dir, there));
}

const WORKSPACE: &str =
    "opencollection: 1.0.0\ninfo:\n  name: W\n  type: workspace\ncollections: []\n";

// Only what the file says tells a workspace from a request that is called so.
#[test]
fn a_workspace_file_is_settled_in_any_spelling_only_if_it_is_one() {
    let request = "info:\n  name: Workspace\n  type: http\n";
    for text in [request, "info: [", "\u{0}"] {
        let c = Clash::new(&["Workspace.yml"])
            .deleted("workspace.yml")
            .saved("workspace.yml");
        if !ignores_case(&c.dir) {
            return;
        }
        put(c.dir.path(), "Workspace.yml", text);
        c.refuses_delete("workspace.yml", |e| matches!(e, ClashError::Renamed));
        c.refuses_mine("workspace.yml", |e| matches!(e, ClashError::Renamed));
    }
    for delete in [true, false] {
        let c = Clash::new(&["Workspace.yml"])
            .deleted("workspace.yml")
            .saved("workspace.yml");
        put(c.dir.path(), "Workspace.yml", WORKSPACE);
        if delete {
            c.delete("workspace.yml", None).expect("deleted");
            assert!(!exists(&c.dir, "Workspace.yml"));
        } else {
            c.use_mine("workspace.yml").expect("written");
            assert_eq!(c.read("Workspace.yml"), "mine");
        }
    }
}

// Under its own spelling the text says nothing about whether it is the file that is meant.
#[test]
fn a_file_called_workspace_is_settled_under_its_own_spelling() {
    for name in ["workspace.yml", "Workspace.yml"] {
        let c = Clash::new(&[name]).deleted(name).saved(name);
        c.use_mine(name).expect("written");
        c.delete(name, None).expect("deleted");
        assert!(!exists(&c.dir, name));
    }
}
