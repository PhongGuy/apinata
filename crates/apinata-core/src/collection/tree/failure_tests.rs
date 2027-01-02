//! What a failed step leaves behind.

use super::*;
use crate::in_place::hook;
use crate::yaml::checked::UNREADABLE;
use tempfile::TempDir;

const ROOT: &str = "opencollection: 1.0.0\ninfo:\n  name: C\n";
const X: &str =
    "info:\n  name: x\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: https://x.test\n";
const F: &str = "info:\n  name: f\n  type: folder\n  seq: 2\n";

fn collection() -> (TempDir, Collection) {
    let dir = TempDir::new().expect("tempdir");
    fs::create_dir(dir.path().join("f")).expect("mkdir");
    for (path, text) in [
        ("opencollection.yml", ROOT),
        ("x.yml", X),
        ("f/folder.yml", F),
    ] {
        fs::write(dir.path().join(path), text).expect("write");
    }
    let c = Collection::open(dir.path()).expect("opens");
    (dir, c)
}

fn ip(rel: &str) -> ItemPath {
    ItemPath::new(rel).expect("path")
}

fn link(target: &Path, at: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    return std::os::unix::fs::symlink(target, at);
    #[cfg(windows)]
    return std::os::windows::fs::symlink_dir(target, at);
}

#[test]
fn a_failed_new_folder_removes_nothing_behind_a_swapped_one() {
    let (dir, mut c) = collection();
    let outside = TempDir::new().expect("tempdir");
    let (at, to) = (dir.path().join("f"), outside.path().to_path_buf());
    // Runs when the new folder is about to go: the link then leads to one of the same name.
    let _hook = hook::set(move |made| {
        fs::create_dir(to.join(made.file_name().expect("a name")))?;
        fs::rename(&at, at.with_extension("kept"))?;
        link(&to, &at)
    });
    let err = c.create_folder(&ip("f"), UNREADABLE).expect_err("refused");
    assert!(err.to_string().contains("would not read back"), "{err}");
    assert_eq!(fs::read_dir(outside.path()).expect("lists").count(), 1);
    let f = fs::symlink_metadata(dir.path().join("f")).expect("the hook made the link");
    assert!(f.is_symlink());
}

#[test]
fn a_new_request_is_not_taken_back_from_behind_a_swapped_folder() {
    let (dir, mut c) = collection();
    let made = c.create_request(&ip("f"), "y").expect("creates");
    let outside = TempDir::new().expect("tempdir");
    fs::write(outside.path().join("y.yml"), X).expect("write");
    fs::rename(dir.path().join("f"), dir.path().join("kept")).expect("set aside");
    link(outside.path(), &dir.path().join("f")).expect("link");
    let err = c.discard_request(&made).expect_err("refused");
    assert_eq!(
        err.to_string(),
        "it changed on disk, so nothing was deleted"
    );
    assert!(outside.path().join("y.yml").exists());
}
