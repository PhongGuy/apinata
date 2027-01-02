//! Renames, moves and restores stay inside the collection when a folder is swapped for a link.
//! The errors are compared as text, since that is what each shell shows.

use crate::tree_support;

use apinata_core::{
    AdoptError, BlockedBy, Change, ChangeKind, Collection, CopyReceipt, DiskState, DropTarget,
    IgnorePolicy, ItemKind, ItemPath, OpenOptions, Trash, TrashError, TrashHandle, TrashLog,
    TreeError, item_ops, restore_blocker,
};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::TempDir;
use tree_support::{
    BROKEN, ROOT, exists, folder, ignores_case, ip, item, link, listing, one, open, request,
    respell, summary, swap,
};

/// A trash that moves what it is given into its own directory and back.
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
    fn restore(&self, handle: &TrashHandle) -> Result<(), TrashError> {
        fs::rename(self.0.path().join(handle.id()), handle.original())
            .map_err(|e| TrashError::Failed(e.to_string()))
    }
}

fn files() -> Vec<(&'static str, String)> {
    vec![
        ("opencollection.yml", ROOT.to_owned()),
        ("a.yml", request("a", 1)),
        ("f/folder.yml", folder("f", 2)),
        ("f/x.yml", request("x", 1)),
        ("f/bad.yml", BROKEN.to_owned()),
        ("f/g/folder.yml", folder("g", 2)),
        ("f/g/y.yml", request("y", 1)),
        ("t/folder.yml", folder("t", 3)),
    ]
}

fn tree() -> (TempDir, Collection) {
    let files = files();
    let files: Vec<(&str, &str)> = files.iter().map(|(p, t)| (*p, t.as_str())).collect();
    open(&files)
}

/// A folder outside the collection that holds the same files as `f`, byte for byte, as another
/// checkout of the collection does. Only the check on the folders can tell them apart.
fn outside() -> TempDir {
    let dir = TempDir::new().expect("tempdir");
    for (path, text) in files() {
        if let Some(rel) = path.strip_prefix("f/") {
            let at = dir.path().join(rel);
            fs::create_dir_all(at.parent().expect("parent")).expect("mkdir");
            fs::write(at, text).expect("write");
        }
    }
    dir
}

type Act = fn(&mut Collection) -> Result<ItemPath, TreeError>;

/// Runs `act` with `swapped` replaced by a link to a folder outside: the error is `text`, and
/// nothing changed on either side.
#[track_caller]
fn refused(swapped: &str, act: Act, text: &str) {
    let ((dir, mut c), out) = (tree(), outside());
    swap(&dir, swapped, out.path());
    let before = (listing(dir.path()), listing(out.path()));
    let err = act(&mut c).expect_err("refused").to_string();
    let after = (listing(dir.path()), listing(out.path()));
    assert_eq!(after, before, "nothing is touched");
    assert_eq!(err, text);
    assert!(c.folder(&ip(swapped)).is_none(), "the tree is read again");
}

#[test]
fn a_rename_below_a_swapped_folder_is_refused() {
    let text = "it changed on disk, so nothing was renamed";
    refused("f", |c| c.rename(&ip("f/x.yml"), "x2", true), text);
    refused("f", |c| c.rename(&ip("f/g"), "g2", true), text);
    refused("f", |c| c.rename(&ip("f/g/y.yml"), "y2", true), text);
    refused("f", |c| c.rename(&ip("f"), "f2", true), text);
    refused("f", |c| c.rename_broken_item(&ip("f/bad.yml"), "ok"), text);
}

#[test]
fn a_move_out_of_a_swapped_folder_is_refused() {
    let text = "it changed on disk, so nothing was moved";
    refused(
        "f",
        |c| c.move_item(&ip("f/x.yml"), DropTarget::Inside(ip("t"))),
        text,
    );
    refused(
        "f",
        |c| c.move_item(&ip("f/g"), DropTarget::Before(ip("a.yml"))),
        text,
    );
    refused(
        "f",
        |c| {
            let record = c.seq_record(&[ip("f"), ip("t")]);
            c.place(&ip("f/x.yml"), &ip("t/x.yml"), &record)
        },
        text,
    );
}

#[test]
fn a_move_into_a_swapped_folder_is_refused() {
    let text = "the folder it was to go to changed on disk, so nothing was moved";
    refused(
        "f",
        |c| c.move_item(&ip("a.yml"), DropTarget::Inside(ip("f"))),
        text,
    );
    refused(
        "f",
        |c| c.move_item(&ip("a.yml"), DropTarget::After(ip("f/g/y.yml"))),
        text,
    );
    // The name is free behind the link, or taken there, and neither answer is asked for.
    for to in ["f/new.yml", "f/x.yml"] {
        let act: Act = match to {
            "f/x.yml" => |c| c.place(&ip("a.yml"), &ip("f/x.yml"), &c.seq_record(&[])),
            _ => |c| c.place(&ip("a.yml"), &ip("f/new.yml"), &c.seq_record(&[])),
        };
        refused("f", act, text);
    }
}

#[test]
fn a_restore_into_a_swapped_folder_is_refused_and_can_be_repeated() {
    // Behind the link the name is free for the first item and taken for the second.
    for (item, taken) in [("f/g", false), ("f/x.yml", true)] {
        let ((dir, mut c), out, bin) = (tree(), outside(), Bin::new());
        if !taken {
            fs::remove_dir_all(out.path().join("g")).expect("rm");
        }
        let trashed = c.trash(&ip(item), &bin).expect("trashes");
        fs::rename(dir.path().join("f"), dir.path().join("kept")).expect("set aside");
        link(out.path(), &dir.path().join("f"));
        let before = listing(out.path());
        let err = c.restore_trashed(&trashed, &bin).expect_err("refused");
        assert_eq!(
            err.to_string(),
            "it changed on disk, so nothing was restored"
        );
        assert_eq!(listing(out.path()), before);
        assert_eq!(bin.len(), 1, "it is still in the trash");
        fs::remove_file(dir.path().join("f"))
            .or_else(|_| fs::remove_dir(dir.path().join("f")))
            .expect("rm the link");
        fs::rename(dir.path().join("kept"), dir.path().join("f")).expect("back");
        c.reload();
        let back = c.restore_trashed(&trashed, &bin).expect("restores");
        assert_eq!(back.renumber_failure(), None);
        assert!(exists(&dir, item));
    }
}

// The record is all that leads back to the item, so a refusal must not drop it.
#[test]
fn a_refused_restore_keeps_the_record_of_the_delete() {
    let ((dir, mut c), out, bin) = (tree(), outside(), Bin::new());
    let logs = TempDir::new().expect("tempdir");
    let log = TrashLog::new(logs.path());
    fs::remove_file(out.path().join("x.yml")).expect("rm");
    item_ops::trash_item_logged(&mut c, "f/x.yml", &bin, Some(&log)).expect("trashes");
    fs::rename(dir.path().join("f"), dir.path().join("kept")).expect("set aside");
    link(out.path(), &dir.path().join("f"));
    let err = item_ops::restore_last_trashed(&mut c, &bin, &log).expect_err("refused");
    assert_eq!(
        err.to_string(),
        "could not restore f/x.yml from the trash: it changed on disk, so nothing was restored"
    );
    fs::remove_file(dir.path().join("f"))
        .or_else(|_| fs::remove_dir(dir.path().join("f")))
        .expect("rm the link");
    fs::rename(dir.path().join("kept"), dir.path().join("f")).expect("back");
    c.reload();
    let back = item_ops::restore_last_trashed(&mut c, &bin, &log).expect("restores");
    assert_eq!(back.item(), &ip("f/x.yml"));
    assert!(exists(&dir, "f/x.yml"));
}

/// Trashes `items` in this order, recorded as one prune named `run`.
fn pruned(c: &mut Collection, bin: &Bin, log: &TrashLog, items: &[&str]) {
    for item in items {
        item_ops::trash_item_logged(c, item, bin, Some(log)).expect("trashes");
    }
    let file = log.file_for(c.root());
    let mut doc: serde_json::Value =
        serde_json::from_slice(&fs::read(&file).expect("record")).expect("json");
    for entry in doc["entries"].as_array_mut().expect("entries") {
        entry["batch"] = "run".into();
    }
    fs::write(&file, doc.to_string()).expect("write");
}

/// Everything in memory with its number, and every file that failed to load.
fn loaded(c: &Collection) -> Vec<(PathBuf, Option<u64>)> {
    let mut found: Vec<_> = c
        .load_errors()
        .iter()
        .map(|e| (e.path().into(), None))
        .collect();
    let environments = c.environments().iter();
    found.extend(environments.map(|e| (e.path().to_path_buf(), None)));
    let mut open = vec![c.tree()];
    while let Some(folder) = open.pop() {
        found.push((folder.path().to_path_buf(), folder.seq()));
        found.extend(
            folder
                .requests()
                .iter()
                .map(|r| (r.path().to_path_buf(), r.seq())),
        );
        let others = folder.opaque_items().iter();
        found.extend(others.map(|o| (o.path().to_path_buf(), o.seq())));
        open.extend(folder.folders());
    }
    found.sort();
    found
}

/// Each way to delete an item that renumbers its siblings, with the error as text.
fn deletes(c: &mut Collection, item: &str, way: &str) -> Result<(), String> {
    let (bin, logs) = (Bin::new(), TempDir::new().expect("tempdir"));
    let log = TrashLog::new(logs.path());
    match way {
        "delete" => c.delete(&ip(item)).map_err(|e| e.to_string()),
        "for good" => (c.delete_for_good(&ip(item), false)).map_err(|e| e.to_string()),
        "trash" => (c.trash(&ip(item), &bin).map(drop)).map_err(|e| e.to_string()),
        _ => item_ops::trash_item_logged(c, item, &bin, Some(&log))
            .map(drop)
            .map_err(|e| e.to_string()),
    }
}

const WAYS: [&str; 4] = ["delete", "for good", "trash", "logged"];

/// A folder `f` whose second request takes a new number once the first is gone.
fn numbered_pair() -> (TempDir, Collection) {
    open(&[
        ("opencollection.yml", ROOT),
        ("f/a.yml", &request("a", 1)),
        ("f/b.yml", &request("b", 2)),
    ])
}

// Behind the link the sibling to renumber is missing, which must not be what the error is about.
#[test]
fn a_delete_below_a_swapped_folder_is_refused_before_its_siblings_are_looked_at() {
    let mut errors = Vec::new();
    for way in WAYS {
        let ((dir, mut c), out) = (numbered_pair(), TempDir::new().expect("tempdir"));
        fs::write(out.path().join("other.yml"), request("other", 1)).expect("write");
        swap(&dir, "f", out.path());
        let before = (listing(dir.path()), listing(out.path()));
        let err = deletes(&mut c, "f/a.yml", way).expect_err("refused");
        assert_eq!((listing(dir.path()), listing(out.path())), before, "{way}");
        let fresh = Collection::open(dir.path()).expect("opens");
        errors.push((way, err, loaded(&c) == loaded(&fresh)));
    }
    let text = "it changed on disk, so nothing was deleted";
    assert_eq!(errors, WAYS.map(|way| (way, text.to_owned(), true)));
}

#[test]
fn a_delete_of_a_file_that_is_gone_still_answers_for_its_siblings_first() {
    for way in ["delete", "for good", "trash"] {
        for edited in [true, false] {
            let (dir, mut c) = numbered_pair();
            fs::remove_file(dir.path().join("f/a.yml")).expect("rm");
            if edited {
                fs::write(dir.path().join("f/b.yml"), request("edited", 2)).expect("write");
            }
            let before = listing(dir.path());
            let err = deletes(&mut c, "f/a.yml", way).expect_err("not there");
            let conflict = err.ends_with("b.yml changed on disk since it was loaded");
            assert_eq!(conflict, edited, "{way}: {err}");
            assert!(!err.contains("nothing was deleted"), "{way}: {err}");
            assert_eq!(listing(dir.path()), before, "{way}");
        }
    }
}

#[test]
fn a_prune_with_a_swapped_folder_is_refused_before_anything_is_restored() {
    // The last delete comes back first, so in one order `a.yml` would be back before the refusal.
    let orders = |item| [["a.yml", item], [item, "a.yml"]];
    let cases = [("f/x.yml", "f"), ("f/g/y.yml", "f/g")];
    for (item, parent) in cases {
        for (order, taken) in orders(item)
            .into_iter()
            .flat_map(|o| [(o, true), (o, false)])
        {
            let ((dir, mut c), out, bin) = (tree(), outside(), Bin::new());
            let logs = TempDir::new().expect("tempdir");
            let log = TrashLog::new(logs.path());
            fs::write(out.path().join("only.yml"), request("only", 7)).expect("write");
            if !taken {
                let behind = item.strip_prefix("f/").expect("below f");
                fs::remove_file(out.path().join(behind)).expect("rm");
            }
            pruned(&mut c, &bin, &log, &order);
            c.reload();
            fs::rename(dir.path().join("f"), logs.path().join("kept")).expect("set aside");
            link(out.path(), &dir.path().join("f"));
            fs::write(dir.path().join("new.yml"), request("new", 9)).expect("write");
            let record = fs::read(log.file_for(c.root())).expect("record");
            let before = (listing(dir.path()), listing(out.path()));

            let err = item_ops::restore_prune(&mut c, &bin, &log, "run").expect_err("refused");
            assert_eq!(
                err.to_string(),
                format!(
                    "cannot restore this prune; nothing in the collection was changed:\n\
                     {item}: its folder {parent}, or one above it, is no longer a real folder; \
                     put the folder back, then restore again"
                )
            );
            assert_eq!((listing(dir.path()), listing(out.path())), before);
            assert_eq!(bin.len(), 2, "both are still in the trash");
            assert_eq!(fs::read(log.file_for(c.root())).expect("record"), record);
            let found = summary(&dir, &c.take_changes());
            let expected = [
                one("f", ChangeKind::Removed, ItemKind::Folder),
                one("new.yml", ChangeKind::Added, ItemKind::Request),
            ];
            assert_eq!(found, expected.concat(), "kept for the shell");
            assert_eq!(
                loaded(&c),
                loaded(&Collection::open(dir.path()).expect("opens"))
            );

            fs::remove_file(dir.path().join("f"))
                .or_else(|_| fs::remove_dir(dir.path().join("f")))
                .expect("rm the link");
            fs::rename(logs.path().join("kept"), dir.path().join("f")).expect("back");
            c.reload();
            let all = item_ops::restore_prune(&mut c, &bin, &log, "run").expect("restores");
            assert_eq!(all.items(), [ip(order[1]), ip(order[0])]);
            assert_eq!(all.warnings(), [""; 0]);
            assert!(exists(&dir, item) && exists(&dir, "a.yml"));
            assert_eq!(bin.len(), 0);
        }
    }
}

#[cfg(unix)]
#[test]
fn a_prune_whose_folder_cannot_be_looked_at_is_refused_with_a_path_in_the_collection() {
    let ((dir, mut c), bin) = (tree(), Bin::new());
    let logs = TempDir::new().expect("tempdir");
    let log = TrashLog::new(logs.path());
    pruned(&mut c, &bin, &log, &["a.yml", "f/g/y.yml", "f/x.yml"]);
    let guard = crate::common::ModeGuard::set(dir.path().join("f"), 0o000);
    if fs::read_dir(dir.path().join("f")).is_ok() {
        return; // running as root: permissions do not block reads
    }
    let err = item_ops::restore_prune(&mut c, &bin, &log, "run").expect_err("refused");
    assert_eq!(
        err.to_string(),
        "cannot restore this prune; nothing in the collection was changed:\n\
         f/x.yml: its folder f can't be opened; allow access to it, then restore again\n\
         f/g/y.yml: its folder f can't be opened; allow access to it, then restore again"
    );
    assert_eq!(bin.len(), 3, "all are still in the trash");
    guard.restore();
    c.reload();
    item_ops::restore_prune(&mut c, &bin, &log, "run").expect("restores");
    assert_eq!(bin.len(), 0);
    assert!(exists(&dir, "f/g/y.yml") && exists(&dir, "f/x.yml"));
}

#[test]
fn what_blocks_a_restore_is_the_outermost_folder_that_is_not_real_or_the_taken_name() {
    let ((dir, _), out) = (tree(), outside());
    let root = dir.path();
    let blocker = |item: &str| restore_blocker(root, &ip(item)).map(|b| (b.at, b.why));
    assert_eq!(blocker("new.yml"), None);
    assert_eq!(blocker("f/g/new.yml"), None);
    assert_eq!(
        blocker("f/x.yml"),
        Some((ip("f/x.yml"), BlockedBy::Taken)),
        "taken by a file"
    );
    assert_eq!(
        blocker("f/g"),
        Some((ip("f/g"), BlockedBy::Taken)),
        "taken by a folder"
    );
    link(&root.join("nowhere"), &root.join("f/dangling.yml"));
    assert_eq!(
        blocker("f/dangling.yml"),
        Some((ip("f/dangling.yml"), BlockedBy::Taken))
    );
    assert_eq!(
        blocker("gone/deep/new.yml"),
        Some((ip("gone"), BlockedBy::NotAFolder)),
        "missing"
    );
    assert_eq!(
        blocker("a.yml/new.yml"),
        Some((ip("a.yml"), BlockedBy::NotAFolder)),
        "a file"
    );
    swap(&dir, "f/g", &out.path().join("g"));
    assert_eq!(
        blocker("f/g/new.yml"),
        Some((ip("f/g"), BlockedBy::NotAFolder)),
        "a nested link"
    );
    assert_eq!(blocker("f/new.yml"), None, "beside it");
    swap(&dir, "f", out.path());
    assert_eq!(
        blocker("f/g/new.yml"),
        Some((ip("f"), BlockedBy::NotAFolder)),
        "the outer one"
    );
    assert_eq!(
        blocker("f/x.yml"),
        Some((ip("f"), BlockedBy::NotAFolder)),
        "before the taken name"
    );
    let below_a_file = restore_blocker(&root.join("a.yml/c"), &ip("new.yml"));
    let why = below_a_file.map(|b| (b.at, b.why));
    let gone = Some((ItemPath::root(), BlockedBy::NotAFolder));
    assert_eq!(why, gone, "a file is above the root");
    let elsewhere = TempDir::new().expect("tempdir");
    let via = elsewhere.path().join("via");
    link(root, &via);
    assert_eq!(restore_blocker(&via, &ip("new.yml")), None, "a linked root");
}

/// A trash that makes the folder an item came from again, as the one on Linux does.
#[derive(Debug)]
struct MakesFolders(Bin);

impl Trash for MakesFolders {
    fn available(&self) -> bool {
        true
    }
    fn trash(&self, path: &Path) -> Result<TrashHandle, TrashError> {
        self.0.trash(path)
    }
    fn restore(&self, handle: &TrashHandle) -> Result<(), TrashError> {
        fs::create_dir_all(handle.original().parent().expect("parent")).expect("mkdir");
        self.0.restore(handle)
    }
}

#[test]
fn a_restore_does_not_make_a_missing_folder_again() {
    let ((dir, mut c), bin) = (tree(), MakesFolders(Bin::new()));
    let trashed = c.trash(&ip("f/g/y.yml"), &bin).expect("trashes");
    fs::rename(dir.path().join("f"), dir.path().join("kept")).expect("set aside");
    let err = c.restore_trashed(&trashed, &bin).expect_err("refused");
    assert!(matches!(err, TreeError::ChangedOnDisk { .. }), "{err:?}");
    assert!(!exists(&dir, "f"));
    assert_eq!(bin.0.len(), 1, "it is still in the trash");
    fs::rename(dir.path().join("kept"), dir.path().join("f")).expect("back");
    // Not reloaded: the fix may be a moment old.
    let back = c.restore_trashed(&trashed, &bin).expect("restores");
    assert_eq!(back.renumber_failure(), None);
    assert!(exists(&dir, "f/g/y.yml"));
    assert!(c.request(&ip("f/g/y.yml")).is_some(), "and loaded");
}

#[cfg(unix)]
#[test]
fn a_restore_below_a_folder_that_cannot_be_looked_into_is_refused_as_changed() {
    let ((dir, mut c), bin) = (tree(), Bin::new());
    let trashed = c.trash(&ip("f/g/y.yml"), &bin).expect("trashes");
    let guard = crate::common::ModeGuard::set(dir.path().join("f"), 0o000);
    if fs::read_dir(dir.path().join("f")).is_ok() {
        return; // running as root: permissions do not block reads
    }
    let err = c.restore_trashed(&trashed, &bin).expect_err("refused");
    assert!(matches!(err, TreeError::ChangedOnDisk { .. }), "{err:?}");
    assert_eq!(bin.len(), 1, "it is still in the trash");
    guard.restore();
    let back = c.restore_trashed(&trashed, &bin).expect("restores");
    assert_eq!(back.renumber_failure(), None);
    assert!(exists(&dir, "f/g/y.yml"));
    assert!(c.request(&ip("f/g/y.yml")).is_some(), "and loaded");
}

#[test]
fn a_restore_reads_the_folder_that_is_back_and_leaves_other_changes_to_a_reload() {
    for unsaved in [false, true] {
        let ((dir, mut c), bin, away) = (tree(), Bin::new(), TempDir::new().expect("tempdir"));
        let (y, x) = (ip("f/g/y.yml"), ip("f/x.yml"));
        if unsaved {
            // A folder that is gone stays in the tree for its unsaved edits.
            let draft = c.request_mut(&x).expect("x");
            draft.set_docs("mine");
        }
        let trashed = c.trash(&y, &bin).expect("trashes");
        let aside = away.path().join("f");
        fs::rename(dir.path().join("f"), &aside).expect("set aside");
        c.reload();
        assert_eq!(c.request(&x).is_some(), unsaved);
        fs::rename(&aside, dir.path().join("f")).expect("back");
        fs::write(dir.path().join("a.yml"), request("other", 1)).expect("write");
        let back = c.restore_trashed(&trashed, &bin).expect("restores");
        assert_eq!(back.renumber_failure(), None);
        assert!(c.request(&y).is_some(), "loaded");
        let x = c.request(&x).expect("its neighbour too");
        assert_eq!(
            (x.is_dirty(), x.disk_state()),
            (unsaved, DiskState::Present)
        );
        let paths = |found: Vec<Change>| -> Vec<_> { found.into_iter().map(|c| c.path).collect() };
        let found = paths(c.take_changes());
        assert!(found.contains(&dir.path().join("f")), "{found:?}");
        assert!(!found.contains(&dir.path().join("a.yml")), "{found:?}");
        assert_eq!(paths(c.reload()), [dir.path().join("a.yml")]);
    }
}

/// A trash that fails once the item is back.
#[derive(Debug)]
struct FailsLate(Bin);

impl Trash for FailsLate {
    fn available(&self) -> bool {
        true
    }
    fn trash(&self, path: &Path) -> Result<TrashHandle, TrashError> {
        self.0.trash(path)
    }
    fn restore(&self, handle: &TrashHandle) -> Result<(), TrashError> {
        self.0.restore(handle)?;
        Err(TrashError::Failed("late".to_owned()))
    }
}

#[test]
fn a_restore_that_fails_late_still_reads_the_folder_that_is_back() {
    let ((dir, mut c), away) = (tree(), TempDir::new().expect("tempdir"));
    let (y, bin) = (ip("f/g/y.yml"), FailsLate(Bin::new()));
    let trashed = c.trash(&y, &bin).expect("trashes");
    let aside = away.path().join("f");
    fs::rename(dir.path().join("f"), &aside).expect("set aside");
    c.reload();
    fs::rename(&aside, dir.path().join("f")).expect("back");
    let err = c.restore_trashed(&trashed, &bin).expect_err("fails");
    assert!(matches!(err, TreeError::Trash { .. }), "{err:?}");
    assert!(exists(&dir, "f/g/y.yml"));
    assert!(c.request(&y).is_some(), "loaded");
}

/// Where names ignore case, `f` still leads to the folder that is named `F` now. Loaded as `f`
/// too, a delete of that one would take the real folder.
#[test]
fn a_restore_never_loads_a_renamed_folder_under_its_old_name() {
    for unsaved in [false, true] {
        let ((dir, mut c), bin, away) = (tree(), Bin::new(), TempDir::new().expect("tempdir"));
        if !exists(&dir, "F") {
            return; // names keep their case apart here
        }
        let x = ip("f/x.yml");
        if unsaved {
            // Its edits keep `f` in the tree, as a folder that is gone.
            c.request_mut(&x).expect("x").set_docs("mine");
        }
        let trashed = c.trash(&ip("f/g"), &bin).expect("trashes");
        let aside = away.path().join("f");
        fs::rename(dir.path().join("f"), &aside).expect("set aside");
        c.reload();
        fs::rename(&aside, dir.path().join("F")).expect("back as F");
        if !unsaved {
            c.reload();
            assert!(c.folder(&ip("F")).is_some());
        }
        let back = c.restore_trashed(&trashed, &bin).expect("restores");
        assert_eq!(back.renumber_failure(), None);
        assert!(exists(&dir, "F/g/y.yml"));
        assert!(c.folder(&ip("f/g")).is_none(), "unsaved: {unsaved}");
        if unsaved {
            let x = c.request(&x).expect("the edits are kept");
            assert_eq!((x.is_dirty(), x.disk_state()), (true, DiskState::Removed));
            continue;
        }
        assert!(c.folder(&ip("f")).is_none());
        c.trash(&ip("f"), &bin).expect_err("there is no f");
        c.reload();
        assert!(c.folder(&ip("f")).is_none(), "nor after a reload");
        assert!(c.request(&ip("F/g/y.yml")).is_some());
    }
}

// The app takes a clear way as a promise that the restore is not refused for its place.
#[test]
fn a_restore_is_refused_for_its_place_exactly_when_something_blocks_it() {
    type Change = fn(&TempDir, &Path);
    let changes: [(&str, Change); 6] = [
        ("nothing", |_, _| {}),
        ("a link", |dir, out| swap(dir, "f/g", out)),
        ("an outer link", |dir, out| swap(dir, "f", out)),
        ("a missing folder", |dir, _| {
            fs::remove_dir_all(dir.path().join("f")).expect("rm")
        }),
        ("a taken name", |dir, _| {
            fs::write(dir.path().join("f/g/y.yml"), "x").expect("write")
        }),
        ("an unrelated link", |dir, out| swap(dir, "t", out)),
    ];
    for (what, change) in changes {
        let ((dir, mut c), out, bin) = (tree(), outside(), MakesFolders(Bin::new()));
        let item = ip("f/g/y.yml");
        let trashed = c.trash(&item, &bin).expect("trashes");
        change(&dir, out.path());
        let blocked = restore_blocker(dir.path(), &item).is_some();
        let refused = match c.restore_trashed(&trashed, &bin) {
            Ok(back) => {
                assert_eq!(back.renumber_failure(), None, "{what}");
                false
            }
            Err(TreeError::ChangedOnDisk { .. } | TreeError::RestoreClash { .. }) => true,
            Err(e) => panic!("{what}: {e:?}"),
        };
        assert_eq!(refused, blocked, "{what}");
        assert_eq!(bin.0.len(), usize::from(blocked), "{what}");
    }
}

#[test]
fn a_collection_opened_through_a_link_still_renames_and_moves() {
    let (dir, _) = tree();
    let elsewhere = TempDir::new().expect("tempdir");
    let via = elsewhere.path().join("via");
    link(dir.path(), &via);
    let mut c = Collection::open(&via).expect("opens");
    let renamed = c.rename(&ip("f/x.yml"), "new", true).expect("renames");
    let moved = c
        .move_item(&renamed, DropTarget::Inside(ip("t")))
        .expect("moves");
    assert_eq!(moved, ip("t/new.yml"));
    assert!(exists(&dir, "t/new.yml"));
}

/// The folder's read error sits on its own path, which ends in `.yml` as a request file's does.
#[cfg(unix)]
#[test]
fn an_unreadable_folder_named_as_a_file_is_renamed_with_its_node() {
    use apinata_core::{ChangeKind::Added, ItemKind::Request};
    use std::os::unix::fs::PermissionsExt;
    let (dir, _) = open(&[
        ("opencollection.yml", ROOT),
        ("n.yml/x.yml", &request("x", 1)),
    ]);
    let old = dir.path().join("n.yml");
    let _g = crate::common::ModeGuard::set(&old, 0o000);
    if fs::read_dir(&old).is_ok() {
        return; // running as root: permissions do not block reads
    }
    let mut c = Collection::open(dir.path()).expect("opens");
    assert!(c.is_broken_item(&ip("n.yml")) && c.folder(&ip("n.yml")).is_some());
    let renamed = c.rename_broken_item(&ip("n.yml"), "m");
    // Its rights come back before anything can fail, or the folder could not be removed.
    let new = dir.path().join("m.yml");
    let at = if new.is_dir() { &new } else { &old };
    fs::set_permissions(at, fs::Permissions::from_mode(0o755)).expect("chmod");
    assert_eq!(renamed.expect("renames"), ip("m.yml"));
    assert!(new.is_dir() && !old.exists());
    assert!(c.folder(&ip("m.yml")).is_some() && c.folder(&ip("n.yml")).is_none());
    let changes = summary(&dir, &c.reload());
    assert_eq!(
        changes,
        one("m.yml/x.yml", Added, Request),
        "only the rights"
    );
}

/// A collection with an item of every kind, broken ones and environments included.
fn every_kind() -> (TempDir, Collection) {
    open(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("a", 1)),
        ("o.yml", &item("soap", "o", 2)),
        ("bad.yml", BROKEN),
        ("f/folder.yml", &folder("f", 3)),
        ("f/x.yml", &request("x", 1)),
        ("f/g/folder.yml", &folder("g", 2)),
        ("f/g/y.yml", &request("y", 1)),
        ("t/folder.yml", &folder("t", 4)),
        ("environments/dev.yml", "name: dev\n"),
        ("environments/bad.yml", BROKEN),
    ])
}

fn as_opened(dir: &TempDir) -> Vec<(PathBuf, Option<u64>)> {
    loaded(&Collection::open(dir.path()).expect("opens"))
}

/// Leaves an unsaved edit in the document at `rel`.
fn edit(c: &mut Collection, rel: &str) {
    if let Some(name) = rel.strip_prefix("environments/") {
        let name = name.strip_suffix(".yml").expect("a file");
        let env = c.environment_mut(name).expect("loaded");
        env.set_color(Some("mine".into()));
    } else if let Some(dir) = rel.strip_suffix("/folder.yml") {
        let file = c.folder_file_mut(&ip(dir)).expect("loaded");
        file.set_docs("mine");
    } else {
        c.request_mut(&ip(rel)).expect("loaded").set_docs("mine");
    }
}

/// Reads the disk after an entry got the name `new`: all of it, or only what a watcher reports,
/// which may be the new name alone.
fn read_again(dir: &TempDir, c: &mut Collection, new: &str, whole: bool) -> Vec<Change> {
    match whole {
        true => c.reload(),
        false => c.reload_path(&dir.path().join(new)),
    }
}

fn replaces_the_old_name(whole: bool) {
    let cases = [
        ("a.yml", "A.yml", ItemKind::Request),
        ("o.yml", "O.yml", ItemKind::Opaque),
        ("f", "F", ItemKind::Folder),
        ("f/g", "f/G", ItemKind::Folder),
        ("f/x.yml", "f/X.yml", ItemKind::Request),
        (
            "environments/dev.yml",
            "environments/Dev.yml",
            ItemKind::Environment,
        ),
    ];
    for (old, new, kind) in cases {
        let (dir, mut c) = every_kind();
        if !ignores_case(&dir) {
            return;
        }
        respell(&dir, old, new);
        let changes = read_again(&dir, &mut c, new, whole);
        let added = one(new, ChangeKind::Added, kind);
        let expected = [added, one(old, ChangeKind::Removed, kind)];
        assert_eq!(summary(&dir, &changes), expected.concat());
        assert_eq!(loaded(&c), as_opened(&dir), "{old}");
        assert_eq!(c.reload(), [], "{old}");
    }
    // A file that did not load has no row of its own, only its error.
    for (old, new) in [
        ("bad.yml", "Bad.yml"),
        ("environments/bad.yml", "environments/Bad.yml"),
    ] {
        let (dir, mut c) = every_kind();
        respell(&dir, old, new);
        read_again(&dir, &mut c, new, whole);
        assert_eq!(loaded(&c), as_opened(&dir), "{old}");
    }
}

// Where names ignore case, `f` still finds the folder that another program named `F`.
#[test]
fn a_reload_replaces_a_name_by_its_other_case() {
    replaces_the_old_name(true);
}

#[test]
fn an_event_below_a_folder_in_another_case_drops_the_whole_folder() {
    let (dir, mut c) = every_kind();
    if !ignores_case(&dir) {
        return;
    }
    respell(&dir, "f", "F");
    let changes = c.reload_path(&dir.path().join("f/g/y.yml"));
    assert_eq!(
        summary(&dir, &changes),
        one("f", ChangeKind::Removed, ItemKind::Folder)
    );
    assert!(c.folder(&ip("f")).is_none());
}

#[test]
fn two_folders_whose_names_differ_in_case_are_two_folders() {
    let (dir, mut c) = every_kind();
    if ignores_case(&dir) {
        return;
    }
    fs::create_dir(dir.path().join("F")).expect("mkdir");
    fs::write(dir.path().join("F/x.yml"), request("other", 1)).expect("write");
    let changes = c.reload();
    assert_eq!(
        summary(&dir, &changes),
        one("F", ChangeKind::Added, ItemKind::Folder)
    );
    edit(&mut c, "f/x.yml");
    assert_eq!(c.reload(), []);
    assert_eq!(loaded(&c), as_opened(&dir));
    c.delete(&ip("f")).expect("deletes");
    assert!(exists(&dir, "F/x.yml") && !exists(&dir, "f"));
    assert_eq!(loaded(&c), as_opened(&dir));
}

// Opening finds these by name, whatever their case, so a reload must not take them for gone.
#[test]
fn files_with_a_fixed_name_stay_loaded_in_any_case() {
    let (dir, _) = open(&[
        ("opencollection.yml", ROOT),
        (".env", "A=1\n"),
        ("f/folder.yml", &folder("shown", 1)),
        ("f/x.yml", &request("x", 1)),
        ("environments/dev.yml", "name: dev\n"),
    ]);
    if !ignores_case(&dir) {
        return;
    }
    for (from, to) in [
        ("opencollection.yml", "OpenCollection.yml"),
        (".env", ".Env"),
        ("f/folder.yml", "f/Folder.yml"),
        ("environments", "Environments"),
    ] {
        respell(&dir, from, to);
    }
    let mut c = Collection::open(dir.path()).expect("opens");
    let before = loaded(&c);
    assert_eq!(c.reload(), []);
    for rel in [".env", "f/folder.yml", "environments/dev.yml"] {
        assert_eq!(c.reload_path(&dir.path().join(rel)), [], "{rel}");
    }
    assert_eq!(loaded(&c), before);
    assert_eq!(c.folder(&ip("f")).expect("f").name(), "shown");
    assert!(c.environment("dev").is_some());
}

// A listing that fails says nothing about the names in the folder, so none of them is gone.
#[cfg(unix)]
#[test]
fn a_folder_that_cannot_be_listed_keeps_everything_loaded() {
    for whole in [true, false] {
        let (dir, mut c) = every_kind();
        let before = loaded(&c);
        // Its files can still be read by name. Dropped before `dir`, also when an assertion fails.
        let guard = crate::common::ModeGuard::set(dir.path().join("f"), 0o300);
        if fs::read_dir(dir.path().join("f")).is_ok() {
            return; // running as root: permissions do not block reads
        }
        let changes = read_again(&dir, &mut c, "f/x.yml", whole);
        assert_eq!(summary(&dir, &changes), [], "whole: {whole}");
        assert_eq!(loaded(&c), before, "whole: {whole}");
        guard.restore();
        assert_eq!(c.reload(), [], "whole: {whole}");
    }
}

/// Whether the document at `rel` is open and holds the text of [`edit`].
fn is_edited(dir: &TempDir, c: &Collection, rel: &str) -> bool {
    let texts = c.file_texts(&dir.path().join(rel));
    texts.is_some_and(|texts| texts.draft.contains("mine"))
}

/// Each entry with its new name, and a document in it under both.
const EDITED: [(&str, &str, &str, &str); 6] = [
    ("a.yml", "A.yml", "a.yml", "A.yml"),
    ("f/x.yml", "f/X.yml", "f/x.yml", "f/X.yml"),
    ("f", "F", "f/x.yml", "F/x.yml"),
    ("f", "F", "f/folder.yml", "F/folder.yml"),
    ("f", "F", "f/g/y.yml", "F/g/y.yml"),
    (
        "environments/dev.yml",
        "environments/Dev.yml",
        "environments/dev.yml",
        "environments/Dev.yml",
    ),
];

/// `document` edited, its entry renamed from `old` to `new`, and the disk read. The edits stay
/// beside the document as it is `now`, however often the disk is read.
fn kept_edits(entry: (&str, &str, &str, &str), whole: bool) -> Option<(TempDir, Collection)> {
    let (old, new, document, now) = entry;
    let (dir, mut c) = every_kind();
    if !ignores_case(&dir) {
        return None;
    }
    edit(&mut c, document);
    respell(&dir, old, new);
    read_again(&dir, &mut c, new, whole);
    for _ in 0..2 {
        assert!(is_edited(&dir, &c, document), "{document}");
        let texts = c.file_texts(&dir.path().join(now));
        assert!(texts.is_some_and(|t| !t.draft.contains("mine")), "{now}");
        assert_eq!(c.reload(), [], "{document}");
    }
    Some((dir, c))
}

// Read again through its old name, a reverted draft would turn clean and its row would stay.
fn reverts_to_nothing(whole: bool) {
    for entry in EDITED {
        let Some((dir, mut c)) = kept_edits(entry, whole) else {
            return;
        };
        let before = listing(dir.path());
        let path = dir.path().join(entry.2);
        c.revert(&path).expect("reverts");
        assert_eq!(listing(dir.path()), before, "{}", entry.2);
        assert_eq!(loaded(&c), as_opened(&dir), "{}", entry.2);
        assert_eq!(c.reload(), [], "{}", entry.2);
    }
}

#[test]
fn unsaved_edits_outlive_a_new_case_and_go_when_they_are_reverted() {
    reverts_to_nothing(true);
}

// The draft goes into the file under its new name, so the old row has nothing left to show. It
// stays until the disk is read again, as the caller may still need the saved file by that name.
#[test]
fn overwriting_with_edits_kept_under_the_old_name_leaves_one_row_after_a_reload() {
    for entry in EDITED {
        let Some((dir, mut c)) = kept_edits(entry, true) else {
            return;
        };
        let (_, _, document, now) = entry;
        let before = listing(dir.path());
        let path = dir.path().join(document);
        c.save_overwrite(&path).expect("saves");
        let text = fs::read_to_string(dir.path().join(now)).expect("read");
        assert!(text.contains("mine"), "{document}: {text}");
        assert_eq!(listing(dir.path()).len(), before.len(), "{document}");
        assert!(c.file_texts(&path).is_some(), "{document}");
        c.reload();
        assert_eq!(loaded(&c), as_opened(&dir), "{document}");
        assert_eq!(c.reload(), [], "{document}");
    }
}

#[test]
fn an_event_for_the_new_name_alone_replaces_the_old_one() {
    replaces_the_old_name(false);
}

#[test]
fn an_event_for_the_new_name_alone_keeps_unsaved_edits_until_they_are_reverted() {
    reverts_to_nothing(false);
}

#[test]
fn unsaved_edits_come_back_with_the_old_name() {
    for entry in EDITED {
        let Some((dir, mut c)) = kept_edits(entry, true) else {
            return;
        };
        let (old, new, document, _) = entry;
        respell(&dir, new, old);
        read_again(&dir, &mut c, old, false);
        assert_eq!(loaded(&c), as_opened(&dir), "{document}");
        assert!(is_edited(&dir, &c, document), "{document}");
        let folder = c.folder(&ip("f")).expect("f");
        assert_eq!(folder.disk_state(), DiskState::Present, "{document}");
    }
}

// The old name still finds the file, but its row must read as removed, so that settling the copy
// leaves the one under the new name.
#[test]
fn a_conflict_copy_for_an_old_name_comes_back_as_removed() {
    let requests = EDITED
        .into_iter()
        .filter(|(_, _, document, _)| ["a.yml", "f/x.yml", "f/g/y.yml"].contains(document));
    for (old, new, document, now) in requests {
        for noticed in [false, true] {
            let (dir, mut c) = every_kind();
            if !ignores_case(&dir) {
                return;
            }
            respell(&dir, old, new);
            if noticed {
                c.reload();
            }
            let what = format!("{old}, {document}, noticed: {noticed}");
            let copy = request("mine", 1);
            let change = c.adopt_conflict_copy(&ip(document), copy.as_bytes());
            assert_eq!(change.expect("adopts").path, dir.path().join(document));
            // The returned change stands for the file, not for the folder that went with it.
            let told = match old == document || noticed {
                true => Vec::new(),
                false => one(old, ChangeKind::Removed, ItemKind::Folder),
            };
            assert_eq!(summary(&dir, &c.take_changes()), told, "{what}");
            let row = c.request(&ip(document)).expect("in the tree");
            assert_eq!(row.disk_state(), DiskState::Removed, "{what}");
            if old != document {
                let folder = c.folder(&ip(old)).expect("in the tree");
                assert_eq!(folder.disk_state(), DiskState::Removed, "{what}");
            }
            let (before, path) = (listing(dir.path()), dir.path().join(document));
            let saved = c.request_mut(&ip(document)).expect("listed").save();
            assert!(saved.is_err(), "{what}: only an overwrite replaces it");
            assert_eq!(listing(dir.path()), before, "{what}");
            c.save_overwrite(&path).expect("saves");
            let text = fs::read_to_string(dir.path().join(now)).expect("read");
            assert!(text.contains("https://x.test/mine"), "{what}: {text}");
            c.reload();
            assert_eq!(loaded(&c), as_opened(&dir), "{what}");
        }
    }
}

#[test]
fn a_batch_of_events_leaves_what_opening_would_load() {
    for backwards in [false, true] {
        let (dir, mut c) = every_kind();
        let mut one_by_one = Collection::open(dir.path()).expect("opens");
        let at = |rel: &str| dir.path().join(rel);
        let mut events = Vec::new();
        if ignores_case(&dir) {
            for (old, new) in [("a.yml", "A.yml"), ("f/x.yml", "f/X.yml"), ("f", "F")] {
                respell(&dir, old, new);
                events.push(at(new));
            }
        } else {
            fs::remove_file(at("a.yml")).expect("rm");
            fs::remove_dir_all(at("f")).expect("rm");
            events.extend([at("a.yml"), at("f")]);
        }
        fs::write(at("new.yml"), request("new", 7)).expect("write");
        fs::write(at("bad.yml"), request("mended", 8)).expect("write");
        events.extend([at("new.yml"), at("bad.yml")]);
        if backwards {
            events.reverse();
        }
        // What is reported twice or lies elsewhere changes nothing.
        events.push(events[0].clone());
        events.push(PathBuf::from("/elsewhere/a.yml"));
        let changes = c.reload_paths(&events);
        assert!(!changes.is_empty());
        assert_eq!(loaded(&c), as_opened(&dir), "backwards: {backwards}");
        for event in &events {
            one_by_one.reload_path(event);
        }
        assert_eq!(loaded(&one_by_one), loaded(&c), "backwards: {backwards}");
        assert_eq!(c.reload_paths(&[] as &[&Path]), []);
        assert_eq!(c.reload(), [], "backwards: {backwards}");
    }
}

/// Each way to take `item` from its place, with the error as text.
fn take(c: &mut Collection, item: &str, way: &str, cut: &CopyReceipt) -> Result<(), String> {
    let text = |e: TreeError| e.to_string();
    let at = ip(item);
    match way {
        "for good" => {
            let is_folder = c.folder(&at).is_some();
            c.delete_for_good(&at, is_folder).map_err(text)
        }
        "empty" => c.delete_empty_folder(&at).map_err(text),
        "rename" => c.rename(&at, "other", true).map(drop).map_err(text),
        "move" => {
            let to = DropTarget::Inside(ip("into"));
            c.move_item(&at, to).map(drop).map_err(text)
        }
        "place" => {
            let to = ip("into").join(at.file_name()).expect("valid");
            c.place(&at, &to, &c.seq_record(&[]))
                .map(drop)
                .map_err(text)
        }
        "cut" => c.remove_copied(&at, cut).map_err(text),
        way => deletes(c, item, way),
    }
}

// Where names ignore case, `f` still finds the folder that another program named `F`.
#[test]
fn nothing_is_taken_through_a_name_that_changed_its_case() {
    let ways = [
        ("delete", "deleted"),
        ("for good", "deleted"),
        ("trash", "deleted"),
        ("logged", "deleted"),
        ("rename", "renamed"),
        ("move", "moved"),
        ("place", "moved"),
        ("cut", "deleted"),
        ("empty", "deleted"),
    ];
    // The entry that is renamed, the item that is acted on, and a document of it.
    let cases = [
        ("f", "F", "f", "f/x.yml"),
        ("f", "F", "f/g", "f/g/y.yml"),
        ("f", "F", "f/x.yml", "f/x.yml"),
        ("a.yml", "A.yml", "a.yml", "a.yml"),
        ("t", "T", "t", "t/folder.yml"),
    ];
    for (from, to, item, document) in cases {
        for (way, done) in ways {
            for kept in [false, true] {
                if way == "empty" && item != "t" {
                    continue;
                }
                let what = format!("{way} {item}, kept: {kept}");
                let (dir, mut c) = every_kind();
                if !ignores_case(&dir) {
                    return;
                }
                fs::create_dir(dir.path().join("into")).expect("mkdir");
                c.reload();
                let (_, cut) = c.paste_source(&ip(item)).expect("source").for_cut();
                if kept {
                    edit(&mut c, document);
                }
                respell(&dir, from, to);
                if kept {
                    // The edits stay in the tree, as those of an item that is gone.
                    c.reload();
                }
                let before = listing(dir.path());
                let err = take(&mut c, item, way, &cut).expect_err(&what);
                assert_eq!(listing(dir.path()), before, "{what}: {err}");
                if kept {
                    assert!(is_edited(&dir, &c, document), "{what}");
                    continue;
                }
                // The record is locked and the folder read again before a logged delete.
                if way != "logged" {
                    let text = format!("it changed on disk, so nothing was {done}");
                    assert_eq!(err, text, "{what}");
                }
                assert_eq!(loaded(&c), as_opened(&dir), "{what}");
            }
        }
    }
}

// Writing the name alone would go into the entry as it is called now, or give it a `folder.yml`.
#[test]
fn a_rename_that_keeps_the_file_name_is_refused_as_well() {
    for (item, name) in [("p", "p"), ("p/x.yml", "x")] {
        for (rename_file, kept) in [(true, true), (true, false), (false, true), (false, false)] {
            let (dir, mut c) = open(&[
                ("opencollection.yml", ROOT),
                ("p/x.yml", &request("other", 1)),
            ]);
            if !ignores_case(&dir) {
                return;
            }
            if kept {
                edit(&mut c, "p/x.yml");
            }
            respell(&dir, "p", "P");
            if kept {
                c.reload();
            }
            let what = format!("{item}, with the file: {rename_file}, kept: {kept}");
            let before = listing(dir.path());
            let result = c.rename(&ip(item), name, rename_file);
            assert_eq!(listing(dir.path()), before, "{what}: {result:?}");
            let err = result.expect_err(&what).to_string();
            assert_eq!(err, "it changed on disk, so nothing was renamed", "{what}");
            assert_eq!(is_edited(&dir, &c, "p/x.yml"), kept, "{what}");
        }
    }
}

#[test]
fn a_broken_file_is_not_taken_through_a_name_that_changed_its_case() {
    for way in ["delete", "for good", "trash", "rename"] {
        let (dir, mut c) = every_kind();
        if !ignores_case(&dir) {
            return;
        }
        respell(&dir, "bad.yml", "Bad.yml");
        let before = listing(dir.path());
        let taken = match way {
            "rename" => {
                (c.rename_broken_item(&ip("bad.yml"), "ok").map(drop)).map_err(|e| e.to_string())
            }
            way => deletes(&mut c, "bad.yml", way),
        };
        let err = taken.expect_err(way);
        assert!(err.starts_with("it changed on disk"), "{way}: {err}");
        assert_eq!(listing(dir.path()), before, "{way}");
        assert_eq!(loaded(&c), as_opened(&dir), "{way}");
    }
}

// A folder that can't be listed can't say what its entries are called.
#[cfg(unix)]
#[test]
fn nothing_is_deleted_from_a_folder_that_cannot_be_listed() {
    let (dir, mut c) = every_kind();
    let guard = crate::common::ModeGuard::set(dir.path().join("f"), 0o300);
    if fs::read_dir(dir.path().join("f")).is_ok() {
        return; // running as root: permissions do not block reads
    }
    let err = c.delete(&ip("f/x.yml")).expect_err("refused");
    assert!(
        matches!(&err, TreeError::Io { path, .. } if *path == dir.path().join("f")),
        "{err:?}"
    );
    assert!(exists(&dir, "f/x.yml"));
    c.reload();
    assert!(
        c.request(&ip("f/x.yml")).is_some(),
        "it is not taken for gone"
    );
    guard.restore();
    c.delete(&ip("f/x.yml")).expect("deletes");
}

/// Runs `act`, a move that leaves the item at its own path: it is refused and `out` is untouched.
#[track_caller]
fn stays(
    out: &Path,
    c: &mut Collection,
    act: impl FnOnce(&mut Collection) -> Result<ItemPath, TreeError>,
) {
    let before = listing(out);
    let result = act(c);
    assert_eq!(listing(out), before, "{result:?}");
    let err = result.expect_err("refused").to_string();
    assert_eq!(err, "it changed on disk, so nothing was moved");
}

// Undoing a rename that kept the file name puts the item back at the path it already has.
#[test]
fn a_title_is_not_put_back_through_a_name_that_changed_its_case() {
    let (dir, mut c) = every_kind();
    if !ignores_case(&dir) {
        return;
    }
    let a = ip("a.yml");
    let record = c.seq_record(&[ItemPath::root()]);
    c.rename(&a, "new", false).expect("renames");
    respell(&dir, "a.yml", "A.yml");
    stays(dir.path(), &mut c, |c| c.place(&a, &a, &record));
    assert_eq!(loaded(&c), as_opened(&dir), "the tree is read again");
}

#[test]
fn a_title_is_not_put_back_through_a_folder_kept_for_its_edits() {
    let (dir, mut c) = every_kind();
    if !ignores_case(&dir) {
        return;
    }
    let t = ip("t");
    let record = c.seq_record(&[ItemPath::root()]);
    c.rename(&t, "new", false).expect("renames");
    edit(&mut c, "t/folder.yml");
    respell(&dir, "t", "T");
    fs::remove_file(dir.path().join("T/folder.yml")).expect("rm");
    c.reload();
    stays(dir.path(), &mut c, |c| c.place(&t, &t, &record));
    assert!(is_edited(&dir, &c, "t/folder.yml"), "the edits are kept");
}

/// Folders `o` and `p` without a `folder.yml`, which a new number would make.
fn plain_folder() -> (TempDir, Collection) {
    open(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("a", 1)),
        ("o/x.yml", &request("x", 1)),
        ("p/x.yml", &request("x", 1)),
    ])
}

#[test]
fn a_folder_is_not_reordered_through_a_name_that_changed_its_case() {
    let (dir, mut c) = plain_folder();
    if !ignores_case(&dir) {
        return;
    }
    respell(&dir, "p", "P");
    stays(dir.path(), &mut c, |c| {
        c.move_item(&ip("p"), DropTarget::Before(ip("o")))
    });
    assert_eq!(loaded(&c), as_opened(&dir), "the tree is read again");
}

#[cfg(unix)]
#[test]
fn a_reorder_of_a_folder_swapped_for_a_link_writes_nothing_outside() {
    let ((dir, mut c), out) = (plain_folder(), TempDir::new().expect("tempdir"));
    fs::write(out.path().join("x.yml"), request("x", 1)).expect("write");
    swap(&dir, "p", out.path());
    let before = listing(dir.path());
    stays(out.path(), &mut c, |c| {
        c.move_item(&ip("p"), DropTarget::Before(ip("o")))
    });
    assert_eq!(listing(dir.path()), before);
    assert_eq!(loaded(&c), as_opened(&dir), "the tree is read again");
}

const WORKSPACE: &str =
    "opencollection: 1.0.0\ninfo:\n  name: W\n  type: workspace\ncollections: []\n";

/// Every folder and item in the tree, without the files that failed to load.
fn rows(c: &Collection) -> Vec<String> {
    let (mut found, mut open) = (Vec::new(), vec![c.tree()]);
    while let Some(folder) = open.pop() {
        for row in folder.siblings() {
            let rel = row.path().strip_prefix(c.root()).expect("inside");
            found.push(rel.to_string_lossy().replace('\\', "/"));
        }
        open.extend(folder.folders());
    }
    found.sort();
    found
}

fn with_settings() -> (TempDir, Collection) {
    open(&[
        ("opencollection.yml", ROOT),
        ("workspace.yml", WORKSPACE),
        ("a.yml", &request("a", 2)),
        ("f/folder.yml", &folder("shown", 1)),
        ("f/x.yml", &request("x", 1)),
        ("environments/dev.yml", "name: dev\n"),
    ])
}

const RESPELLED: [(&str, &str); 4] = [
    ("opencollection.yml", "OpenCollection.yml"),
    ("workspace.yml", "Workspace.yml"),
    ("f/folder.yml", "f/Folder.yml"),
    ("environments", "Environments"),
];

// Opening looks settings up, so where names ignore case it finds them in any spelling.
#[test]
fn settings_spelled_in_another_case_are_no_items() {
    for (old, new) in RESPELLED {
        let (dir, mut c) = with_settings();
        if !ignores_case(&dir) {
            return;
        }
        let before = loaded(&c);
        respell(&dir, old, new);
        assert_eq!(as_opened(&dir), before, "{new}, opened");
        assert_eq!(c.reload(), [], "{new}");
        for event in [new, "Environments/dev.yml"] {
            let changes = c.reload_path(&dir.path().join(event));
            assert_eq!(changes, [], "{new}, event for {event}");
        }
        assert_eq!(loaded(&c), before, "{new}, read again");
        assert_eq!(c.folder(&ip("f")).expect("f").name(), "shown");
        assert!(c.environment("dev").is_some());
    }
}

#[test]
fn unsaved_settings_outlive_another_spelling() {
    let (dir, mut c) = with_settings();
    if !ignores_case(&dir) {
        return;
    }
    edit(&mut c, "f/folder.yml");
    respell(&dir, "f/folder.yml", "f/Folder.yml");
    assert_eq!(c.reload_path(&dir.path().join("f/Folder.yml")), []);
    assert_eq!(c.reload(), []);
    assert!(is_edited(&dir, &c, "f/folder.yml"));
    let file = c.folder_file_mut(&ip("f")).expect("f");
    file.save().expect("saves");
    let text = fs::read_to_string(dir.path().join("f/Folder.yml")).expect("read");
    assert!(text.contains("mine"), "{text}");
    // Reading works through any spelling, so ask the listing which one the save left.
    let mut names = fs::read_dir(dir.path().join("f")).expect("list");
    assert!(names.any(|e| e.expect("entry").file_name() == "Folder.yml"));
    assert_eq!(rows(&c), ["a.yml", "f", "f/x.yml"]);
}

// Only what the file says tells a workspace from a request that is called so.
#[test]
fn a_request_named_workspace_is_an_item_until_it_is_a_workspace() {
    for whole in [true, false] {
        let (dir, mut c) = open(&[
            ("opencollection.yml", ROOT),
            ("Workspace.yml", &request("Workspace", 1)),
        ]);
        let at = dir.path().join("Workspace.yml");
        assert_eq!(rows(&c), ["Workspace.yml"]);
        assert_eq!(read_again(&dir, &mut c, "Workspace.yml", whole), []);
        assert_eq!(rows(&c), ["Workspace.yml"]);
        if ignores_case(&dir) {
            fs::write(&at, WORKSPACE).expect("write");
            let changes = read_again(&dir, &mut c, "Workspace.yml", whole);
            let gone = one("Workspace.yml", ChangeKind::Removed, ItemKind::Request);
            assert_eq!(summary(&dir, &changes), gone);
            assert_eq!(loaded(&c), as_opened(&dir));
            assert!(rows(&c).is_empty());
            fs::write(&at, request("Workspace", 1)).expect("write");
            let changes = read_again(&dir, &mut c, "Workspace.yml", whole);
            let back = one("Workspace.yml", ChangeKind::Added, ItemKind::Request);
            assert_eq!(summary(&dir, &changes), back);
        }
        c.delete(&ip("Workspace.yml")).expect("deletes");
        assert!(!at.exists());
    }
}

#[test]
fn a_broken_file_named_workspace_keeps_its_error() {
    let (dir, mut c) = open(&[("opencollection.yml", ROOT), ("Workspace.yml", BROKEN)]);
    let before = loaded(&c);
    assert_eq!(c.load_errors().len(), 1);
    assert_eq!(c.reload(), []);
    assert_eq!(c.reload_path(&dir.path().join("Workspace.yml")), []);
    assert_eq!(loaded(&c), before);
    c.delete(&ip("Workspace.yml")).expect("deletes");
    assert!(!exists(&dir, "Workspace.yml"));
}

fn open_as_app(dir: &TempDir) -> Collection {
    let options = OpenOptions::new().ignore(IgnorePolicy::BrunoApp);
    Collection::open_with(dir.path(), &options).expect("opens")
}

// Settings the collection ignores are not read, so an entry that finds them is an item.
#[test]
fn another_spelling_of_an_ignored_name_is_an_item() {
    let ignored = format!(
        "{ROOT}extensions:\n  bruno:\n    ignore:\n      - f/folder.yml\n      - environments\n"
    );
    let shown = ["Environments", "Environments/r.yml", "f", "f/Folder.yml"];
    let make = || {
        let (dir, _) = open(&[
            ("opencollection.yml", &ignored),
            ("f/Folder.yml", &request("mine", 1)),
            ("Environments/r.yml", &request("r", 1)),
        ]);
        let c = open_as_app(&dir);
        assert_eq!(rows(&c), shown);
        (dir, c)
    };
    for item in ["f/Folder.yml", "Environments/r.yml", "Environments"] {
        let (dir, mut c) = make();
        assert_eq!(c.reload(), []);
        if item == "Environments" {
            // Its delete numbers `f`, which can't get a settings file while that name is taken.
            fs::remove_file(dir.path().join("f/Folder.yml")).expect("rm");
            c.reload();
        }
        c.delete(&ip(item)).expect("deletes");
        assert!(!exists(&dir, item));
    }
    for whole in [true, false] {
        let (dir, mut c) = make();
        if !ignores_case(&dir) {
            return;
        }
        for (root, now, envs) in [(ROOT, &["f"][..], 1), (ignored.as_str(), &shown[..], 0)] {
            fs::write(dir.path().join("opencollection.yml"), root).expect("write");
            read_again(&dir, &mut c, "opencollection.yml", whole);
            assert_eq!(rows(&c), now);
            assert_eq!(c.environments().len(), envs);
            let folder = c.folder(&ip("f")).expect("f");
            assert_eq!(folder.file().is_some(), envs == 1);
            assert_eq!(loaded(&c), loaded(&open_as_app(&dir)));
            assert_eq!(c.reload(), []);
        }
    }
}

#[test]
fn a_folder_file_named_in_another_case_in_the_root_is_an_item() {
    let (dir, mut c) = open(&[
        ("opencollection.yml", ROOT),
        ("Folder.yml", &request("Folder", 1)),
    ]);
    assert_eq!(rows(&c), ["Folder.yml"]);
    assert_eq!(c.reload(), []);
    assert_eq!(c.reload_path(&dir.path().join("Folder.yml")), []);
    c.delete(&ip("Folder.yml")).expect("deletes");
    assert!(!exists(&dir, "Folder.yml"));
}

#[test]
fn where_names_keep_their_case_another_spelling_is_an_item() {
    for beside in [false, true] {
        for (exact, other) in RESPELLED {
            let (dir, _) = with_settings();
            if ignores_case(&dir) {
                return;
            }
            // Without its root file a folder is no collection.
            let beside = beside || exact == "opencollection.yml";
            let at = dir.path().join(exact);
            match beside {
                true => {}
                false if at.is_dir() => fs::remove_dir_all(&at).expect("rm"),
                false => fs::remove_file(&at).expect("rm"),
            }
            let file = match other {
                "Environments" => "Environments/r.yml",
                other => other,
            };
            let path = dir.path().join(file);
            fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
            fs::write(&path, request("mine", 1)).expect("write");
            let mut c = Collection::open(dir.path()).expect("opens");
            assert!(rows(&c).iter().any(|row| row == other), "{other}");
            assert_eq!(c.reload(), [], "{other}");
            assert_eq!(c.reload_path(&path), [], "{other}");
            let settings = || {
                let all = listing(dir.path()).into_iter();
                all.filter(|(p, _)| p.starts_with(exact))
                    .collect::<Vec<_>>()
            };
            let before = settings();
            assert_eq!(!before.is_empty(), beside, "{exact}");
            c.delete(&ip(other)).expect("deletes");
            assert!(!exists(&dir, other), "{other}");
            assert_eq!(settings(), before, "{other}");
        }
    }
}

// Once the entry is gone the disk can't say what it was, so its name alone has to.
#[test]
fn an_event_under_another_spelling_reaches_the_settings() {
    let (dir, mut c) = with_settings();
    if !ignores_case(&dir) {
        return;
    }
    respell(&dir, "f/folder.yml", "f/Folder.yml");
    respell(&dir, "environments", "Environments");
    respell(&dir, "opencollection.yml", "OpenCollection.yml");
    let at = |rel: &str| dir.path().join(rel);
    let mut event = |rel: &str| {
        let changes = c.reload_path(&at(rel));
        assert_eq!(loaded(&c), as_opened(&dir), "{rel}");
        summary(&dir, &changes)
    };
    let (modified, removed) = (ChangeKind::Modified, ChangeKind::Removed);

    fs::write(at("f/Folder.yml"), folder("other", 1)).expect("write");
    assert_eq!(
        event("f/Folder.yml"),
        one("f/folder.yml", modified, ItemKind::Folder)
    );
    fs::write(at("Environments/dev.yml"), "name: dev\ncolor: red\n").expect("write");
    assert_eq!(
        event("Environments/dev.yml"),
        one("environments/dev.yml", modified, ItemKind::Environment)
    );
    fs::write(at("OpenCollection.yml"), ROOT.replace("name: c", "name: d")).expect("write");
    assert_eq!(
        event("OpenCollection.yml"),
        one("opencollection.yml", modified, ItemKind::Collection)
    );

    fs::rename(at("f/Folder.yml"), at("f/other.txt")).expect("rename");
    assert_eq!(
        event("f/Folder.yml"),
        one("f/folder.yml", removed, ItemKind::Folder)
    );
    fs::remove_file(at("Environments/dev.yml")).expect("rm");
    assert_eq!(
        event("Environments/dev.yml"),
        one("environments/dev.yml", removed, ItemKind::Environment)
    );
    assert_eq!(c.folder(&ip("f")).expect("f").name(), "f");
    assert_eq!(c.name(), "d");
}

// Where names ignore case the directory is found as `f/folder.yml` too.
#[test]
fn a_directory_named_as_a_folder_file_is_listed_once() {
    let (dir, mut c) = open(&[
        ("opencollection.yml", ROOT),
        ("f/Folder.yml/x.yml", &request("x", 1)),
    ]);
    let once = ["f", "f/Folder.yml", "f/Folder.yml/x.yml"];
    assert_eq!(rows(&c), once);
    for event in ["f/Folder.yml", "f/Folder.yml/x.yml", "f/folder.yml"] {
        assert_eq!(c.reload_path(&dir.path().join(event)), [], "{event}");
        assert_eq!(rows(&c), once, "{event}");
        assert!(c.load_errors().is_empty(), "{event}: it is no broken file");
    }
    assert_eq!(c.reload(), []);
    assert_eq!(rows(&c), once);
    c.delete(&ip("f/Folder.yml")).expect("deletes");
    assert!(!exists(&dir, "f/Folder.yml"));
}

#[test]
fn a_folder_named_as_a_workspace_file_is_an_item() {
    let (dir, mut c) = open(&[
        ("opencollection.yml", ROOT),
        ("Workspace.yml/x.yml", &request("x", 1)),
    ]);
    let shown = ["Workspace.yml", "Workspace.yml/x.yml"];
    assert_eq!(rows(&c), shown);
    for event in ["Workspace.yml", "Workspace.yml/x.yml", "workspace.yml"] {
        assert_eq!(c.reload_path(&dir.path().join(event)), [], "{event}");
    }
    assert_eq!(c.reload(), []);
    assert_eq!(rows(&c), shown);
    c.delete(&ip("Workspace.yml")).expect("deletes");
    assert!(!exists(&dir, "Workspace.yml"));
}

/// A collection that still shows the row `item`, whose file is settings by now.
fn stale_settings(item: &str) -> (TempDir, Collection) {
    let (dir, mut c) = open(&[
        ("opencollection.yml", ROOT),
        ("a.yml", &request("a", 1)),
        ("g/x.yml", &request("x", 1)),
        ("h/Environments/dev.yml", &request("dev", 1)),
        ("Workspace.yml", &request("Workspace", 2)),
        ("into/x.yml", &request("x", 1)),
    ]);
    // Only an undo gives an item such a name.
    let put = |c: &mut Collection, made: &ItemPath, to: &str| {
        let record = c.seq_record(&[]);
        c.place(made, &ip(to), &record).expect("goes there");
    };
    match item {
        "g/Folder.yml" => {
            let made = c.create_request(&ip("g"), "Folder").expect("creates");
            put(&mut c, &made, item);
        }
        "Workspace.yml" => fs::write(dir.path().join(item), WORKSPACE).expect("write"),
        _ => {
            let to = DropTarget::Inside(ItemPath::root());
            let moved = c.move_item(&ip("h/Environments"), to).expect("moves");
            put(&mut c, &moved, "Environments");
        }
    }
    assert!(rows(&c).iter().any(|row| row == item), "{item}");
    (dir, c)
}

#[test]
fn a_row_whose_file_is_settings_now_is_not_taken() {
    let ways = [
        ("delete", "deleted"),
        ("for good", "deleted"),
        ("trash", "deleted"),
        ("logged", "deleted"),
        ("rename", "renamed"),
        ("move", "moved"),
        ("place", "moved"),
        ("cut", "deleted"),
    ];
    for item in [
        "g/Folder.yml",
        "Workspace.yml",
        "Environments",
        "Environments/dev.yml",
    ] {
        for (way, done) in ways {
            let what = format!("{way} {item}");
            let (dir, mut c) = stale_settings(item);
            if !ignores_case(&dir) {
                return;
            }
            let (_, cut) = c.paste_source(&ip(item)).expect("source").for_cut();
            let before = listing(dir.path());
            let err = take(&mut c, item, way, &cut).expect_err(&what);
            assert_eq!(listing(dir.path()), before, "{what}: {err}");
            // A logged delete reads only the folder's own entries again, before it asks for the row.
            if way == "logged" {
                c.reload();
            } else {
                let text = format!("it changed on disk, so nothing was {done}");
                assert_eq!(err, text, "{what}");
            }
            assert_eq!(loaded(&c), as_opened(&dir), "{what}");
            assert!(!rows(&c).iter().any(|row| row == item), "{what}");
        }
    }
}

#[test]
fn a_conflict_copy_of_settings_does_not_open_as_a_request() {
    for item in ["f/Folder.yml", "Workspace.yml", "Environments/dev.yml"] {
        let (dir, mut c) = with_settings();
        if !ignores_case(&dir) {
            return;
        }
        for (old, new) in RESPELLED {
            respell(&dir, old, new);
        }
        let before = loaded(&c);
        let copy = request("copy", 1);
        let result = c.adopt_conflict_copy(&ip(item), copy.as_bytes());
        assert!(
            matches!(result, Err(AdoptError::NotARequest)),
            "{item}: {result:?}"
        );
        assert_eq!(loaded(&c), before, "{item}");
    }
}

#[test]
fn an_empty_folder_that_is_settings_now_is_not_deleted() {
    let (dir, mut c) = stale_settings("Environments");
    if !ignores_case(&dir) {
        return;
    }
    fs::remove_file(dir.path().join("Environments/dev.yml")).expect("rm");
    let before = listing(dir.path());
    let err = c
        .delete_empty_folder(&ip("Environments"))
        .expect_err("kept");
    assert_eq!(listing(dir.path()), before);
    assert_eq!(
        err.to_string(),
        "it changed on disk, so nothing was deleted"
    );
    assert_eq!(loaded(&c), as_opened(&dir));
}

// There the folder is an ordinary one, and `Folder.yml` holds its settings.
#[test]
fn settings_in_an_ignored_environments_folder_read_as_when_opened() {
    let root = format!("{ROOT}extensions:\n  bruno:\n    ignore:\n      - environments\n");
    for name in ["environments", "Environments"] {
        let at = |file: &str| format!("{name}/{file}");
        let (dir, _) = open(&[
            ("opencollection.yml", &root),
            (&at("Folder.yml"), &folder("shown", 1)),
            (&at("r.yml"), &request("r", 1)),
        ]);
        if !ignores_case(&dir) {
            return;
        }
        let mut c = open_as_app(&dir);
        let before = (loaded(&c), rows(&c));
        let title = c.folder(&ip(name)).map(|f| f.name().to_owned());
        assert_eq!(
            title.as_deref(),
            (name == "Environments").then_some("shown")
        );
        for event in [at("Folder.yml"), at("folder.yml")] {
            assert_eq!(c.reload_path(&dir.path().join(event)), [], "{name}");
        }
        assert_eq!(c.reload(), [], "{name}");
        assert_eq!((loaded(&c), rows(&c)), before, "{name}");
        assert!(c.environments().is_empty(), "{name}");
    }
}

// Without a listing nobody can say whether the file is the folder's settings.
#[cfg(unix)]
#[test]
fn a_conflict_copy_in_a_folder_that_cannot_be_listed_is_refused() {
    let (dir, mut c) = with_settings();
    let before = loaded(&c);
    let _guard = crate::common::ModeGuard::set(dir.path().join("f"), 0o300);
    if fs::read_dir(dir.path().join("f")).is_ok() {
        return; // running as root: permissions do not block reads
    }
    let result = c.adopt_conflict_copy(&ip("f/Folder.yml"), request("copy", 1).as_bytes());
    assert!(
        matches!(&result, Err(AdoptError::Unreadable { message }) if message.contains("denied")),
        "{result:?}"
    );
    assert_eq!(loaded(&c), before);
}

#[test]
fn a_restore_whose_siblings_cannot_be_numbered_is_still_a_restore() {
    let ((dir, mut c), out, bin) = (tree(), outside(), Bin::new());
    let trashed = c.trash(&ip("a.yml"), &bin).expect("trashes");
    swap(&dir, "f", out.path());
    let before = listing(out.path());
    let back = c.restore_trashed(&trashed, &bin).expect("it is back");
    let why = back.renumber_failure().expect("`f` kept its number");
    assert!(
        why.ends_with("changed on disk since it was loaded"),
        "{why}"
    );
    assert!(exists(&dir, "a.yml"));
    assert_eq!(bin.len(), 0);
    assert_eq!(listing(out.path()), before);
}

#[cfg(unix)]
#[test]
fn a_restore_below_a_closed_folder_names_that_folder_and_keeps_the_record() {
    for item in ["f/g/y.yml", "f/x.yml"] {
        let ((dir, mut c), bin) = (tree(), Bin::new());
        let logs = TempDir::new().expect("tempdir");
        let log = TrashLog::new(logs.path());
        item_ops::trash_item_logged(&mut c, item, &bin, Some(&log)).expect("trashes");
        let closed = crate::common::ModeGuard::set(dir.path().join("f"), 0o000);
        if fs::read_dir(dir.path().join("f")).is_ok() {
            return; // running as root: permissions do not block reads
        }
        let err = item_ops::restore_last_trashed(&mut c, &bin, &log).expect_err("refused");
        assert_eq!(
            err.to_string(),
            format!(
                "cannot restore {item}: its folder f can't be opened, so nothing was changed; \
                 allow access to it, then restore again"
            )
        );
        assert_eq!(bin.len(), 1, "it is still in the trash");
        closed.restore();
        c.reload();
        item_ops::restore_last_trashed(&mut c, &bin, &log).expect("restores");
        assert!(exists(&dir, item));
    }
}

#[cfg(unix)]
#[test]
fn a_folder_that_cannot_be_looked_into_blocks_what_is_below_it() {
    use BlockedBy::{NotAFolder, Unreadable};
    let ((dir, _), out) = (tree(), outside());
    let blocker = |item: &str| restore_blocker(dir.path(), &ip(item)).map(|b| (b.at, b.why));
    let closed = crate::common::ModeGuard::set(dir.path().join("f"), 0o000);
    if fs::read_dir(dir.path().join("f")).is_ok() {
        return; // running as root: permissions do not block reads
    }
    // Whether the name is taken there can't be told.
    for item in ["f/x.yml", "f/new.yml", "f/g/new.yml", "f/gone/new.yml"] {
        assert_eq!(blocker(item), Some((ip("f"), Unreadable)), "{item}");
    }
    assert_eq!(blocker("t/new.yml"), None, "beside it");
    closed.restore();
    let inner = crate::common::ModeGuard::set(dir.path().join("f/g"), 0o000);
    assert_eq!(blocker("f/g/new.yml"), Some((ip("f/g"), Unreadable)));
    assert_eq!(blocker("f/new.yml"), None, "above it");
    inner.restore();
    // Behind a link nothing is asked.
    let _behind = crate::common::ModeGuard::set(out.path().join("g"), 0o000);
    swap(&dir, "f", out.path());
    assert_eq!(blocker("f/g/new.yml"), Some((ip("f"), NotAFolder)));
    let _root = crate::common::ModeGuard::set(dir.path(), 0o000);
    let root = Some((ItemPath::root(), Unreadable));
    assert_eq!(blocker("new.yml"), root);
    assert_eq!(blocker("t/new.yml"), root);
}

// The last case gets as far as the rename: a folder nobody may write to can still get another
// name, but the name inside it can't be written, so it goes back.
#[cfg(unix)]
#[test]
fn a_rename_the_disk_refuses_leaves_the_old_name_in_the_file() {
    use crate::common::ModeGuard;
    for (item, locked) in [("a.yml", "."), ("f/x.yml", "f"), ("t", "."), ("t", "t")] {
        let (dir, mut c) = tree();
        let before = listing(dir.path());
        let mode = ModeGuard::set(dir.path().join(locked), 0o555);
        if fs::write(dir.path().join(locked).join("probe"), "").is_ok() {
            return; // Root may write anyway.
        }
        let renamed = c.rename(&ip(item), "new", true);
        drop(mode);
        assert_eq!(listing(dir.path()), before, "{item} in {locked}");
        let err = renamed.expect_err("refused");
        assert!(matches!(err, TreeError::Io { .. }), "{err:?}");
        let name = match c.request(&ip(item)) {
            Some(request) => request.name().to_string(),
            None => c.folder(&ip(item)).expect("still there").name().to_string(),
        };
        assert_ne!(name, "new");
    }
}

#[test]
fn a_conflict_is_found_before_anything_is_renamed() {
    let theirs = |file: &str| match file {
        "t/folder.yml" => folder("theirs", 3),
        _ => request("theirs", 1),
    };
    for (item, file) in [("a.yml", "a.yml"), ("t", "t/folder.yml")] {
        let (dir, mut c) = tree();
        fs::write(dir.path().join(file), theirs(file)).expect("write");
        let before = listing(dir.path());
        let err = c.rename(&ip(item), "new", true).expect_err("a conflict");
        assert!(
            matches!(&err, TreeError::Conflict { path } if *path == dir.path().join(file)),
            "{err:?}"
        );
        assert_eq!(listing(dir.path()), before);
    }
}

#[cfg(windows)]
#[test]
fn a_folder_with_a_held_file_keeps_its_name_on_disk_and_inside() {
    use std::os::windows::fs::OpenOptionsExt as _;
    let (dir, mut c) = tree();
    let before = listing(dir.path());
    let mut options = fs::OpenOptions::new();
    let held = options.read(true).share_mode(0);
    let held = held.open(dir.path().join("f/x.yml")).expect("held");
    let err = c.rename(&ip("f"), "new", true).expect_err("held");
    assert!(matches!(err, TreeError::Io { .. }), "{err:?}");
    drop(held);
    assert_eq!(listing(dir.path()), before);
    assert_ne!(c.folder(&ip("f")).expect("still there").name(), "new");
    assert_eq!(c.rename(&ip("f"), "new", true).expect("renames"), ip("new"));
}

/// Gives the item at `path` the unsaved docs `text`.
fn note(c: &mut Collection, path: &str, text: &str) {
    match c.folder_file_mut(&ip(path)) {
        Some(file) => file.set_docs(text),
        None => c.request_mut(&ip(path)).expect("loaded").set_docs(text),
    };
}

/// The unsaved docs of the item at `path`.
fn noted(c: &Collection, path: &str) -> String {
    let docs = match c.folder(&ip(path)) {
        Some(folder) => folder.file().map(|file| file.docs()),
        None => c.request(&ip(path)).map(|request| request.docs()),
    };
    docs.expect("loaded")
}

/// Takes `path` off the disk; the tree keeps it, for the unsaved docs `kept`.
fn keep_removed(dir: &TempDir, c: &mut Collection, path: &str) {
    note(c, path, "kept");
    let at = dir.path().join(path);
    match at.is_dir() {
        true => fs::remove_dir_all(&at).expect("rm"),
        false => fs::remove_file(&at).expect("rm"),
    }
    c.reload();
    assert_eq!(noted(c, path), "kept", "the tree keeps it");
}

/// Two requests, two folders and a file that does not load. The first of each pair is listed
/// first, so a lookup by a name both had would find it.
fn pairs() -> (TempDir, Collection) {
    open(&[
        ("opencollection.yml", ROOT),
        ("login.yml", &request("login", 1)),
        ("x.yml", &request("x", 2)),
        ("bad.yml", BROKEN),
        ("g/folder.yml", &folder("g", 3)),
        ("g/x.yml", &request("x", 1)),
        ("h/folder.yml", &folder("h", 4)),
    ])
}

#[test]
fn a_rename_leaves_the_name_of_an_item_kept_for_its_edits() {
    for (item, name, kept, free, file) in [
        ("x.yml", "login", "login.yml", "login 1.yml", "login 1.yml"),
        ("h", "g", "g", "g 1", "g 1/folder.yml"),
    ] {
        let (dir, mut c) = pairs();
        keep_removed(&dir, &mut c, kept);
        note(&mut c, item, "own");
        assert_eq!(c.rename(&ip(item), name, true).expect("renames"), ip(free));
        assert_eq!(
            (noted(&c, kept), noted(&c, free)),
            ("kept".into(), "own".into())
        );
        let text = fs::read_to_string(dir.path().join(file)).expect("reads");
        assert!(text.contains(&format!("name: {name}\n")), "{text}");
        assert!(!exists(&dir, kept));
    }
}

#[test]
fn a_broken_file_leaves_the_name_of_a_request_kept_for_its_edits() {
    let (dir, mut c) = pairs();
    keep_removed(&dir, &mut c, "login.yml");
    let renamed = c.rename_broken_item(&ip("bad.yml"), "login");
    assert_eq!(renamed.expect("renames"), ip("login 1.yml"));
}

#[test]
fn a_move_leaves_the_name_of_a_request_kept_for_its_edits() {
    let (dir, mut c) = pairs();
    keep_removed(&dir, &mut c, "g/x.yml");
    note(&mut c, "x.yml", "own");
    let moved = c.move_item(&ip("x.yml"), DropTarget::Inside(ip("g")));
    assert_eq!(moved.expect("moves"), ip("g/x 1.yml"));
    assert_eq!(noted(&c, "g/x.yml"), "kept");
    assert_eq!(noted(&c, "g/x 1.yml"), "own");
}

#[test]
fn an_item_is_not_put_back_onto_one_kept_for_its_edits() {
    let (dir, mut c) = pairs();
    let record = c.seq_record(&[ItemPath::root()]);
    c.rename(&ip("x.yml"), "new", true).expect("renames");
    fs::write(dir.path().join("x.yml"), request("x", 1)).expect("write");
    c.reload();
    keep_removed(&dir, &mut c, "x.yml");
    note(&mut c, "new.yml", "own");
    let before = listing(dir.path());
    let err = c.place(&ip("new.yml"), &ip("x.yml"), &record);
    let err = err.expect_err("refused");
    assert!(
        matches!(&err, TreeError::Taken { path } if *path == dir.path().join("x.yml")),
        "{err:?}"
    );
    assert_eq!(listing(dir.path()), before);
    assert_eq!(
        (noted(&c, "x.yml"), noted(&c, "new.yml")),
        ("kept".into(), "own".into())
    );
}
