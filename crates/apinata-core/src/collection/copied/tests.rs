//! What happens between the check of an original and the removal of each file, which no caller can
//! stage from outside.

use super::*;
use std::thread::sleep;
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
    // Joined name by name, so that it prints as the error does on Windows too.
    let file = dir.path().join("f").join("folder.yml");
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

/// `x.yml` in a folder of its own, as an entry that was removed but is still listed.
fn still_listed() -> (TempDir, PathBuf) {
    let dir = TempDir::new().expect("tempdir");
    let file = dir.path().join("f/x.yml");
    fs::create_dir(dir.path().join("f")).expect("mkdir");
    fs::write(&file, X).expect("write");
    (dir, file)
}

#[test]
fn a_directory_whose_removed_entries_linger_is_waited_for() {
    let (dir, file) = still_listed();
    let f = dir.path().join("f");
    let mut pauses = 0;
    remove_emptied(&f, &f, &BTreeSet::from([file.as_path()]), |_| {
        pauses += 1;
        if pauses == 3 {
            fs::remove_file(&file).expect("rm");
        }
    })
    .expect("removes once empty");
    // On Windows a scanner that holds the folder can add a pause.
    assert!(pauses >= 3, "tries again until it is empty");
    assert!(!f.exists());
}

#[test]
fn a_directory_that_stays_full_is_given_up_with_everything_in_it() {
    let (dir, file) = still_listed();
    let f = dir.path().join("f");
    let gone = BTreeSet::from([file.as_path()]);
    let err = remove_emptied(&f, &f, &gone, sleep).expect_err("never empties");
    assert_eq!(err.kind(), ErrorKind::DirectoryNotEmpty);
    assert!(file.exists(), "waiting removes nothing");

    // With a new file in it, there is nothing to wait for, even if the old one goes meanwhile.
    fs::write(f.join("new.txt"), "keep me").expect("write");
    let mut pauses = 0;
    let err = remove_emptied(&f, &f, &gone, |_| {
        pauses += 1;
        let _ = fs::remove_file(&file);
    })
    .expect_err("holds a new file");
    assert_eq!(err.kind(), ErrorKind::DirectoryNotEmpty);
    assert!(f.join("new.txt").exists());
    assert!(pauses <= 1, "gives up at the first look");
}

// Beyond the link the directory is empty by the next attempt, so only the check keeps it.
#[cfg(unix)]
#[test]
fn a_folder_swapped_for_a_link_during_the_wait_keeps_what_it_leads_to() {
    let dir = TempDir::new().expect("tempdir");
    let (f, moved) = (dir.path().join("f"), dir.path().join("moved"));
    let (inner, file) = (f.join("g/h"), f.join("g/h/x.yml"));
    fs::create_dir_all(&inner).expect("mkdir");
    fs::write(&file, X).expect("write");
    let mut swapped = false;
    let result = remove_emptied(&f, &inner, &BTreeSet::from([file.as_path()]), |_| {
        if !std::mem::replace(&mut swapped, true) {
            fs::rename(f.join("g"), &moved).expect("moves");
            std::os::unix::fs::symlink("../moved", f.join("g")).expect("link");
            fs::remove_file(moved.join("h/x.yml")).expect("rm");
        }
    });
    assert!(swapped, "waits for the listed file");
    result.expect_err("stops at the link");
    assert!(moved.join("h").is_dir());
}

#[cfg(windows)]
#[test]
fn a_read_only_directory_that_stays_full_is_read_only_again() {
    let (dir, file) = still_listed();
    let f = dir.path().join("f");
    let mut flags = fs::metadata(&f).expect("stat").permissions();
    flags.set_readonly(true);
    fs::set_permissions(&f, flags).expect("sets the flag");
    remove_emptied(&f, &f, &BTreeSet::from([file.as_path()]), sleep).expect_err("never empties");
    assert!(fs::metadata(&f).expect("stat").permissions().readonly());
    assert!(file.exists());
}

/// Every `.yml` file under `dir`, by its path from there.
fn yml_files(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut files = Vec::new();
    let mut open = vec![dir.to_path_buf()];
    while let Some(at) = open.pop() {
        for entry in fs::read_dir(&at).expect("lists") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                open.push(path);
            } else if path.extension().is_some_and(|e| e == "yml") {
                files.push((path_in(dir, &path), fs::read(&path).expect("read")));
            }
        }
    }
    files.sort();
    files
}

// Ordinary files must stay movable, so each one kept here needs a reason.
#[test]
fn a_copy_says_all_that_the_fixtures_say_but_for_these() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let files = yml_files(&dir);
    let vendored = files.iter().filter(|(name, _)| name.starts_with("bruno/"));
    assert_eq!(vendored.count(), 27);
    let kept: Vec<&str> = (files.iter())
        .filter(|(_, bytes)| matches!(beyond_copy(bytes, true, false), Beyond::Settings))
        .map(|(name, _)| name.as_str())
        .collect();
    let cases = "reference/2026-10-09-writer-parity/expected/cases";
    assert_eq!(
        kept,
        [
            // Does not load: it holds a raw U+2028.
            format!("{cases}/scalar-control.yml"),
            // `0b11` reads as the number 3.
            format!("{cases}/scalar-number-like.yml"),
            // Its `info` is no mapping, so the paste would replace it.
            format!("{cases}/struct-blockkey-after-blank.yml"),
            // Does not load: it escapes half a surrogate pair.
            "reference/2026-10-14-bru-migration-parity/expected/synthetic/basics/multiline-straddle-carrier.yml".to_owned(),
        ]
    );
}
