//! The write-folder rules for script `fs` grants.

use apinata_core::{WriteFolderError, check_write_folder};
use std::fs;
use std::path::Path;
use tempfile::TempDir;

fn tree(dirs: &[&str]) -> TempDir {
    let d = TempDir::new().unwrap();
    for dir in dirs {
        fs::create_dir_all(d.path().join(dir)).unwrap();
    }
    d
}

#[test]
fn a_real_folder_beneath_the_root_is_accepted() {
    let d = tree(&["out", "data/out"]);
    assert_eq!(check_write_folder(d.path(), Path::new("out")), Ok(()));
    assert_eq!(check_write_folder(d.path(), Path::new("data/out")), Ok(()));
    assert_eq!(check_write_folder(d.path(), &d.path().join("out")), Ok(()));
}

#[test]
fn the_root_dot_paths_and_reserved_names_are_refused() {
    let d = tree(&[
        ".git/hooks",
        "node_modules/x",
        "Node_Modules",
        "environments",
        "a/ENVIRONMENTS/b",
        "out",
    ]);
    let check = |f: &str| check_write_folder(d.path(), Path::new(f));
    assert_eq!(check(""), Err(WriteFolderError::Root));
    assert_eq!(check("."), Err(WriteFolderError::Outside));
    assert_eq!(check("out/.."), Err(WriteFolderError::Outside));
    assert_eq!(check(".git/hooks"), Err(WriteFolderError::Hidden));
    assert_eq!(check("node_modules/x"), Err(WriteFolderError::Reserved));
    assert_eq!(check("Node_Modules"), Err(WriteFolderError::Reserved));
    assert_eq!(check("environments"), Err(WriteFolderError::Reserved));
    assert_eq!(check("a/ENVIRONMENTS/b"), Err(WriteFolderError::Reserved));
    assert_eq!(check("../out"), Err(WriteFolderError::Outside));
    assert_eq!(check("GIT~1"), Err(WriteFolderError::Alias));
}

#[test]
fn a_missing_folder_or_a_file_is_refused() {
    let d = tree(&["data"]);
    fs::write(d.path().join("data/f.txt"), "x").unwrap();
    assert_eq!(
        check_write_folder(d.path(), Path::new("nope")),
        Err(WriteFolderError::Missing)
    );
    assert_eq!(
        check_write_folder(d.path(), Path::new("data/f.txt")),
        Err(WriteFolderError::NotDirectory)
    );
}

#[test]
fn dot_components_are_refused_as_the_trust_file_refuses_them() {
    let d = tree(&["out", "x"]);
    let check = |f: &Path| check_write_folder(d.path(), f);
    assert_eq!(check(Path::new("out/../x")), Err(WriteFolderError::Outside));
    assert_eq!(check(Path::new("./out")), Err(WriteFolderError::Outside));
    assert_eq!(
        check(&d.path().join("out/../x")),
        Err(WriteFolderError::Outside)
    );
}

#[cfg(unix)]
#[test]
fn a_folder_that_cannot_be_looked_at_reports_the_io_error() {
    use std::os::unix::fs::PermissionsExt;
    let d = tree(&["locked/out"]);
    let locked = d.path().join("locked");
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    // A superuser reads through any mode, so there is nothing to refuse.
    let readable = fs::read_dir(&locked).is_ok();
    let got = check_write_folder(d.path(), Path::new("locked/out"));
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
    if readable {
        return;
    }
    assert_eq!(
        got,
        Err(WriteFolderError::Unreadable(
            std::io::ErrorKind::PermissionDenied
        ))
    );
    assert_eq!(
        got.unwrap_err().to_string(),
        "the write folder could not be checked: permission denied"
    );
}

#[cfg(unix)]
#[test]
fn a_symlink_anywhere_on_the_folder_path_is_refused() {
    let d = tree(&["real/out", ".git/hooks"]);
    std::os::unix::fs::symlink(d.path().join("real"), d.path().join("link")).unwrap();
    std::os::unix::fs::symlink(d.path().join(".git/hooks"), d.path().join("logs")).unwrap();
    let check = |f: &str| check_write_folder(d.path(), Path::new(f));
    assert_eq!(check("link/out"), Err(WriteFolderError::Symlink));
    assert_eq!(check("logs"), Err(WriteFolderError::Symlink));
    assert_eq!(check("real/out"), Ok(()));
}

#[test]
fn refusals_read_as_plain_sentences() {
    assert_eq!(
        WriteFolderError::Root.to_string(),
        "the write folder cannot be the collection root"
    );
    assert_eq!(
        WriteFolderError::Symlink.to_string(),
        "the write folder's path cannot pass through a symbolic link"
    );
}
