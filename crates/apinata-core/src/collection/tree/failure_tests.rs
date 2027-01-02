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

/// The item, the file that holds its name, and where both are after a rename to `new`.
const CASES: [(&str, &str, &str, &str); 2] = [
    ("x.yml", "x.yml", "new.yml", "new.yml"),
    ("f", "f/folder.yml", "new", "new/folder.yml"),
];

/// Lets another program write the file at `at` right before the first rename, after everything
/// was asked, and runs `next` for each rename after that.
fn edited_before_the_rename(
    at: PathBuf,
    mut next: impl FnMut() -> std::io::Result<()> + 'static,
) -> hook::Set {
    let mut first = true;
    hook::set(move |_| {
        if std::mem::take(&mut first) {
            return fs::write(&at, "info:\n  name: theirs\n");
        }
        next()
    })
}

#[test]
fn a_name_that_cannot_be_written_puts_the_file_name_back() {
    for (item, file, new, _) in CASES {
        let (dir, mut c) = collection();
        let _hook = edited_before_the_rename(dir.path().join(file), || Ok(()));
        let err = c.rename(&ip(item), "new", true).expect_err("a conflict");
        // The error names the file where it is, not where it was for a moment.
        assert!(
            matches!(&err, TreeError::Conflict { path } if *path == dir.path().join(file)),
            "{err:?}"
        );
        assert!(dir.path().join(file).exists() && !dir.path().join(new).exists());
        assert!(c.request(&ip(item)).is_some() || c.folder(&ip(item)).is_some());
    }
}

#[test]
fn a_file_name_that_cannot_go_back_is_reported_with_the_new_place() {
    for (item, file, new, new_file) in CASES {
        let (dir, mut c) = collection();
        let busy = || Err(std::io::Error::other("busy"));
        let _hook = edited_before_the_rename(dir.path().join(file), busy);
        let err = c.rename(&ip(item), "new", true).expect_err("not written");
        let what = if item == "f" { "folder" } else { "file" };
        let start =
            format!("the {what} is now `{new}`, but the name inside it is still the old one: ");
        assert!(err.to_string().starts_with(&start), "{err}");
        let TreeError::NameNotWritten { moved, source, .. } = err else {
            panic!("{err:?}")
        };
        assert_eq!(moved, ip(new));
        assert!(
            matches!(&*source, TreeError::Conflict { path } if *path == dir.path().join(new_file)),
            "{source:?}"
        );
        // The tree follows the disk.
        assert!(c.request(&ip(new)).is_some() || c.folder(&ip(new)).is_some());
        assert!(c.request(&ip(item)).is_none() && c.folder(&ip(item)).is_none());
    }
}

// With every rename failing, only a check that comes before the first one can name the fault.
#[test]
fn a_name_that_cannot_be_written_is_found_before_any_rename() {
    for (item, file, text) in [
        ("x.yml", "x.yml", X),
        ("f", "f/folder.yml", F),
        ("bare", "bare/folder.yml", F),
        ("broken", "", ""),
    ] {
        let (dir, _) = collection();
        for folder in ["bare", "broken"] {
            fs::create_dir(dir.path().join(folder)).expect("mkdir");
        }
        fs::write(dir.path().join("broken/folder.yml"), "info: [").expect("write");
        let mut c = Collection::open(dir.path()).expect("opens");
        if !file.is_empty() {
            let theirs = text.replace("name: ", "name: their ");
            fs::write(dir.path().join(file), theirs).expect("write");
        }
        let _hook = hook::set(|_| Err(std::io::Error::other("a rename was tried")));
        let err = c.rename(&ip(item), "new", true).expect_err("refused");
        match &err {
            TreeError::Conflict { path } => assert_eq!(*path, dir.path().join(file)),
            TreeError::Io { source, .. } if item == "broken" => {
                assert_eq!(source.to_string(), "folder.yml does not load");
            }
            _ => panic!("{item}: {err:?}"),
        }
    }
}

// On Linux a rename between two names of one file succeeds and leaves both, so the old name is
// taken again when the name inside can't be written.
#[cfg(target_os = "linux")]
#[test]
fn a_file_name_that_was_taken_meanwhile_is_not_put_back() {
    const THEIRS: &str = "info:\n  name: theirs\n";
    let (dir, mut c) = collection();
    let (old, new) = (dir.path().join("x.yml"), dir.path().join("new.yml"));
    let mut first = true;
    let _hook = hook::set(move |_| {
        if std::mem::take(&mut first) {
            fs::write(&old, THEIRS)?;
            fs::hard_link(&old, &new)?;
        }
        Ok(())
    });
    let err = c.rename(&ip("x.yml"), "new", true).expect_err("refused");
    assert!(
        matches!(&err, TreeError::NameNotWritten { moved, folder: false, .. } if *moved == ip("new.yml")),
        "{err:?}"
    );
    let text = fs::read_to_string(dir.path().join("x.yml")).expect("reads");
    assert_eq!(text, THEIRS);
}

#[cfg(windows)]
#[test]
fn a_rename_in_case_alone_is_taken_back() {
    for (item, file, name, new) in [
        ("x.yml", "x.yml", "X", "X.yml"),
        ("f", "f/folder.yml", "F", "F"),
    ] {
        let (dir, mut c) = collection();
        let _hook = edited_before_the_rename(dir.path().join(file), || Ok(()));
        let err = c.rename(&ip(item), name, true).expect_err("a conflict");
        assert!(
            matches!(&err, TreeError::Conflict { path } if *path == dir.path().join(file)),
            "{err:?}"
        );
        let entries = fs::read_dir(dir.path()).expect("lists");
        let names: Vec<_> = entries.map(|e| e.expect("entry").file_name()).collect();
        assert!(names.iter().any(|n| n == item), "{names:?}");
        assert!(!names.iter().any(|n| n == new), "{names:?}");
        assert!(c.request(&ip(item)).is_some() || c.folder(&ip(item)).is_some());
    }
}
