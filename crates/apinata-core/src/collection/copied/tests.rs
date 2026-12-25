//! What happens between the check of an original and the removal of each file, which no caller can
//! stage from outside.

use super::*;
use tempfile::TempDir;

const ROOT: &str = "opencollection: 1.0.0\ninfo:\n  name: C\n";
const FOLDER: &str = "info:\n  name: f\n  type: folder\n  seq: 1\n";
const X: &str =
    "info:\n  name: x\n  type: http\n  seq: 1\nhttp:\n  method: GET\n  url: https://x.test\n";

/// Copies and checks the folder `f` of `files`, where a name that ends in `/` is a directory,
/// runs `meanwhile` on its path, then removes it.
fn removed_after(
    files: &[(&str, &str)],
    meanwhile: impl FnOnce(&Path),
) -> (TempDir, Result<(), TreeError>) {
    let dir = TempDir::new().expect("tempdir");
    let full = dir.path().join("f");
    fs::create_dir(&full).expect("mkdir");
    fs::write(dir.path().join("opencollection.yml"), ROOT).expect("write");
    for (name, text) in files {
        let path = full.join(name);
        if name.ends_with('/') {
            fs::create_dir_all(path).expect("mkdir");
            continue;
        }
        fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        fs::write(path, text).expect("write");
    }
    let item = ItemPath::new("f").expect("path");
    let c = Collection::open(dir.path()).expect("opens");
    let (_, receipt) = c.paste_source(&item).expect("source").for_cut();
    let found = check(&full, &item, true, &receipt).expect("all of it was copied");
    meanwhile(&full);
    let result = remove(&full, &item, &found);
    (dir, result)
}

#[test]
fn a_file_saved_after_the_check_stays_and_so_does_the_rest() {
    let newer = X.replace("x.test", "x.test/newer");
    let (dir, result) = removed_after(&[("x.yml", X)], |f| {
        fs::write(f.join("x.yml"), &newer).expect("write");
    });
    let err = result.expect_err("kept");
    assert!(matches!(err, TreeError::CopyChanged { .. }), "{err:?}");
    let now = fs::read_to_string(dir.path().join("f/x.yml")).expect("there");
    assert_eq!(now, newer);
}

// `folder.yml` is removed last, so by then `x.yml` is gone.
#[test]
fn a_file_saved_halfway_stays_and_the_removal_says_it_was_partial() {
    let newer = format!("{FOLDER}docs: mine\n");
    let (dir, result) = removed_after(&[("folder.yml", FOLDER), ("x.yml", X)], |f| {
        fs::write(f.join("folder.yml"), &newer).expect("write");
    });
    let file = dir.path().join("f/folder.yml");
    assert_eq!(
        result.expect_err("stops").to_string(),
        format!(
            "only part of it was deleted: {}: it changed after it was copied",
            file.display()
        )
    );
    assert_eq!(fs::read_to_string(file).expect("there"), newer);
    assert!(!dir.path().join("f/x.yml").exists());
}

// A link to the same bytes still reads as copied, so only its type gives it away.
#[cfg(unix)]
#[test]
fn a_file_swapped_for_a_link_after_the_check_stays() {
    let (dir, result) = removed_after(&[("x.yml", X)], |f| {
        fs::rename(f.join("x.yml"), f.with_file_name("moved.yml")).expect("moves");
        std::os::unix::fs::symlink("../moved.yml", f.join("x.yml")).expect("link");
    });
    let err = result.expect_err("kept");
    assert!(matches!(err, TreeError::CopyChanged { .. }), "{err:?}");
    assert!(fs::symlink_metadata(dir.path().join("f/x.yml")).is_ok());
}

// Through the link both a file and an inner directory would still look as they were checked.
#[cfg(unix)]
#[test]
fn a_folder_swapped_for_a_link_after_the_check_keeps_what_it_leads_to() {
    for (files, inside, partly) in [
        (&[("g/x.yml", X)][..], "x.yml", false),
        (&[("g/h/", "")], "h", false),
        (&[("a.yml", X), ("g/x.yml", X)], "x.yml", true),
    ] {
        let (dir, result) = removed_after(files, |f| {
            fs::rename(f.join("g"), f.with_file_name("moved")).expect("moves");
            std::os::unix::fs::symlink("../moved", f.join("g")).expect("link");
        });
        let err = result.expect_err("kept");
        assert!(dir.path().join("moved").join(inside).exists(), "{err:?}");
        assert!(fs::symlink_metadata(dir.path().join("f/g")).is_ok());
        let link = dir.path().join("f/g");
        if partly {
            let why = format!(
                "only part of it was deleted: {}: it changed after it was copied",
                link.join(inside).display()
            );
            assert_eq!(err.to_string(), why);
        } else {
            assert!(matches!(err, TreeError::CopyChanged { .. }), "{err:?}");
        }
    }
}

#[test]
fn a_file_that_goes_after_the_check_is_no_failure_and_a_new_one_stays() {
    let files = [("folder.yml", FOLDER), ("x.yml", X)];
    let (dir, result) = removed_after(&files, |f| {
        fs::remove_file(f.join("x.yml")).expect("rm");
    });
    result.expect("removes");
    assert!(!dir.path().join("f").exists());

    let (dir, result) = removed_after(&files, |f| {
        fs::write(f.join("late.txt"), "keep me").expect("write");
    });
    let err = result.expect_err("the folder is not empty");
    assert!(matches!(err, TreeError::PartlyDeleted { .. }), "{err:?}");
    let late = fs::read_to_string(dir.path().join("f/late.txt")).expect("there");
    assert_eq!(late, "keep me");
}
