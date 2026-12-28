//! What counts as a free name and as a file that is still in place.

use super::*;
use tempfile::TempDir;

fn dir_with(files: &[&str]) -> TempDir {
    let dir = TempDir::new().expect("tempdir");
    for name in files {
        fs::write(dir.path().join(name), *name).expect("write");
    }
    dir
}

pub(crate) fn link(target: &Path, at: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(target, at).expect("symlink");
    #[cfg(windows)]
    if target.is_dir() {
        std::os::windows::fs::symlink_dir(target, at).expect("symlink");
    } else {
        std::os::windows::fs::symlink_file(target, at).expect("symlink");
    }
}

#[test]
fn a_name_is_free_only_when_nothing_or_the_entry_itself_has_it() {
    let dir = dir_with(&["a.yml", "b.yml"]);
    let at = |name: &str| dir.path().join(name);
    fs::create_dir(at("folder")).expect("mkdir");
    link(&at("a.yml"), &at("to-a.yml"));
    link(&at("nowhere"), &at("dangling.yml"));
    link(&at("folder"), &at("to-folder"));
    fs::hard_link(at("a.yml"), at("hard.yml")).expect("hard link");
    let free = |from: &str, to: &str| is_free(&at(from), &at(to)).expect("answers");
    assert!(free("a.yml", "new.yml"));
    assert!(free("a.yml", "a.yml"), "its own name");
    for (from, to) in [
        ("a.yml", "b.yml"),
        ("a.yml", "folder"),
        // A link is an entry of its own, both ways round and wherever it leads.
        ("to-a.yml", "a.yml"),
        ("a.yml", "to-a.yml"),
        ("to-folder", "folder"),
        ("a.yml", "dangling.yml"),
        // One file under two names: renaming one to the other would lose a name.
        ("a.yml", "hard.yml"),
        // A source that is gone can't be the entry that has the name.
        ("gone.yml", "a.yml"),
    ] {
        assert!(!free(from, to), "{from} to {to}");
    }
}

#[test]
fn only_the_case_of_a_name_may_differ() {
    let same = |a: &str, b: &str| differ_in_case(Path::new(a), Path::new(b));
    assert!(same("f/get.yml", "f/Get.yml"));
    assert!(same("f/\u{e6}ble", "f/\u{c6}BLE"));
    assert!(!same("f/get.yml", "f/got.yml"));
    assert!(!same("f/get.yml", "g/Get.yml"));
    assert!(!same("f/get.yml", "F/Get.yml"), "one parent, spelled once");
}

/// One file with one link, whose names differ only in their case.
const RESPELLED: Names = Names {
    one_entry: true,
    is_folder: false,
    links: 1,
    differ_in_case: true,
};

#[test]
fn no_name_is_free_where_a_rename_never_respells_an_entry() {
    for is_folder in [false, true] {
        let names = Names {
            is_folder,
            ..RESPELLED
        };
        assert!(!names.can_swap(false), "{names:?}");
    }
}

#[test]
fn a_hard_link_is_no_other_spelling_of_the_name() {
    let hard = Names {
        links: 2,
        differ_in_case: false,
        ..RESPELLED
    };
    assert!(!hard.can_swap(true), "the rename would do nothing");
    // One of its names in another case is respelled, the other stays.
    let cased = Names {
        links: 2,
        ..RESPELLED
    };
    assert!(cased.can_swap(true));
}

#[test]
fn an_entry_can_be_respelled_where_a_rename_does_it() {
    assert!(RESPELLED.can_swap(true));
    // The spellings of an accent differ in more than case, and only a file can have hard links.
    let accent = Names {
        differ_in_case: false,
        ..RESPELLED
    };
    assert!(accent.can_swap(true));
    let folder = Names {
        is_folder: true,
        links: 3,
        ..accent
    };
    assert!(folder.can_swap(true));
    let other = Names {
        one_entry: false,
        ..RESPELLED
    };
    assert!(!other.can_swap(true));
}

#[test]
fn a_file_behind_a_linked_folder_is_not_removed() {
    let (dir, out) = (dir_with(&[]), dir_with(&["x.yml"]));
    link(out.path(), &dir.path().join("f"));
    let item = ItemPath::new("f/x.yml").expect("valid");
    let spot = Spot::Item {
        root: dir.path(),
        item: &item,
        kind: Kind::File,
        ignore: None,
    };
    let refused = spot.remove_file().expect_err("not a real folder");
    assert!(matches!(refused, Refusal::Changed), "{refused:?}");
    assert!(out.path().join("x.yml").exists());
}

#[test]
fn a_segment_ending_in_a_dot_or_a_space_is_another_name_on_windows() {
    for (path, other) in [
        ("x.", true),
        ("x ", true),
        ("x./a.yml", true),
        ("f/x /a.yml", true),
        ("a.yml", false),
        (".x/a b.yml", false),
        ("f.g/a.yml", false),
    ] {
        let item = ItemPath::new(path).expect("valid");
        assert_eq!(windows_reads_another_name(item.segments()), other, "{path}");
    }
}

#[test]
fn a_name_with_a_separator_or_a_colon_is_another_name_on_windows() {
    let other = |rel: &str| windows_reads_another_name(rel.split('/'));
    for rel in ["l\\new.txt", "f/l\\new.txt", "f/a.txt:s", "C:/a.txt"] {
        assert!(other(rel), "{rel}");
    }
    assert!(!other("f/a.txt"), "a plain path");
}

#[test]
fn a_rename_is_refused_at_either_end_and_moves_nothing() {
    let (dir, out) = (dir_with(&[]), dir_with(&["x.yml"]));
    for name in ["f", "t"] {
        fs::create_dir(dir.path().join(name)).expect("mkdir");
    }
    fs::write(dir.path().join("f/x.yml"), "mine").expect("write");
    let item = |path: &str| ItemPath::new(path).expect("valid");
    let (from, to) = (item("f/x.yml"), item("t/x 1.yml"));
    let spot = |item| Spot::Item {
        root: dir.path(),
        item,
        kind: Kind::File,
        ignore: None,
    };
    fs::remove_dir(dir.path().join("t")).expect("rm");
    link(out.path(), &dir.path().join("t"));
    let refused = spot(&from).rename(&spot(&to)).expect_err("the target");
    assert!(
        matches!(&refused, Refusal::TargetChanged { folder } if *folder == item("t")),
        "{refused:?}"
    );
    assert!(dir.path().join("f/x.yml").exists());
    fs::remove_dir_all(dir.path().join("f")).expect("rm");
    link(out.path(), &dir.path().join("f"));
    let free = item("x.yml");
    let refused = spot(&from).rename(&spot(&free)).expect_err("the source");
    assert!(matches!(refused, Refusal::Changed), "{refused:?}");
    assert_eq!(fs::read_dir(out.path()).expect("outside").count(), 1);
}

// Everything below rests on rules only Windows has, so only its own CI job proves it.

#[cfg(windows)]
fn holding(path: &Path) -> fs::File {
    use std::os::windows::fs::OpenOptionsExt as _;
    let mut options = fs::OpenOptions::new();
    let file = options.read(true).share_mode(0).open(path);
    file.expect("held for this test alone")
}

/// Makes a junction, which unlike a link needs no right that a user may lack.
#[cfg(windows)]
fn junction(target: &Path, at: &Path) {
    let made = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(at)
        .arg(target)
        .output()
        .expect("cmd runs");
    assert!(made.status.success(), "{made:?}");
}

#[cfg(windows)]
#[test]
fn a_name_in_another_case_is_free_for_the_entry_that_has_it() {
    let dir = dir_with(&["get.yml", "other.yml"]);
    let at = |name: &str| dir.path().join(name);
    fs::create_dir(at("users")).expect("mkdir");
    assert!(is_free(&at("get.yml"), &at("Get.yml")).expect("answers"));
    assert!(is_free(&at("users"), &at("Users")).expect("answers"));
    assert!(!is_free(&at("other.yml"), &at("Get.yml")).expect("answers"));
    // Another program that lets nobody read the file doesn't hide which file it is.
    let held = holding(&at("get.yml"));
    assert!(is_free(&at("get.yml"), &at("Get.yml")).expect("answers"));
    drop(held);
    // The link shares its target's name in another case only through what it leads to.
    link(&at("get.yml"), &at("link.yml"));
    assert!(!is_free(&at("link.yml"), &at("GET.yml")).expect("answers"));
    assert!(is_free(&at("link.yml"), &at("Link.yml")).expect("answers"));
    // Nothing is there to follow, so this passes only when the link itself is opened.
    link(&at("nowhere"), &at("lost.yml"));
    assert!(is_free(&at("lost.yml"), &at("Lost.yml")).expect("answers"));
}

#[cfg(windows)]
#[test]
fn a_junction_is_an_entry_of_its_own() {
    let dir = dir_with(&[]);
    let at = |name: &str| dir.path().join(name);
    fs::create_dir(at("real")).expect("mkdir");
    junction(&at("real"), &at("junction"));
    let meta = fs::symlink_metadata(at("junction")).expect("meta");
    assert!(!meta.is_dir(), "not a real folder");
    assert!(!is_free(&at("junction"), &at("real")).expect("answers"));
    assert!(!is_free(&at("junction"), &at("Real")).expect("answers"));
}

// The premise of putting a name back: such a rename fails, whole, and passes once it is let go.
#[cfg(windows)]
#[test]
fn a_folder_with_a_held_file_is_not_renamed() {
    let dir = dir_with(&[]);
    let (from, to) = (dir.path().join("f"), dir.path().join("g"));
    fs::create_dir(&from).expect("mkdir");
    fs::write(from.join("x.yml"), "x").expect("write");
    let held = holding(&from.join("x.yml"));
    fs::rename(&from, &to).expect_err("held");
    assert!(from.join("x.yml").exists() && !to.exists());
    drop(held);
    fs::rename(&from, &to).expect("renames");
    assert!(to.join("x.yml").exists());
}

#[cfg(windows)]
#[test]
fn a_file_behind_a_junction_is_not_removed() {
    let (dir, out) = (dir_with(&[]), dir_with(&["x.yml"]));
    junction(out.path(), &dir.path().join("f"));
    let item = ItemPath::new("f/x.yml").expect("valid");
    let spot = Spot::Item {
        root: dir.path(),
        item: &item,
        kind: Kind::File,
        ignore: None,
    };
    let refused = spot.remove_file().expect_err("not a real folder");
    assert!(matches!(refused, Refusal::Changed), "{refused:?}");
    assert!(out.path().join("x.yml").exists());
}

#[test]
fn only_a_fresh_listing_says_that_a_name_is_another_one() {
    let dir = dir_with(&["a.yml"]);
    let item = |path: &str| ItemPath::new(path).expect("valid");
    let mut names = Listings::default();
    let mut alias = |path: &str| names.alias(dir.path(), &item(path)).expect("answers");
    assert_eq!(alias("a.yml"), None);
    fs::create_dir(dir.path().join("new")).expect("mkdir");
    fs::write(dir.path().join("new/b.yml"), "b").expect("write");
    assert_eq!(alias("new/b.yml"), None, "made after the folder was listed");
    assert_eq!(
        alias("gone/b.yml"),
        None,
        "what is missing has no other name"
    );
}

#[test]
fn a_name_that_is_looked_up_when_a_collection_opens_has_no_other_spelling() {
    let looked_up = |path: &str| found_by_lookup(&path.split('/').collect::<Vec<_>>());
    for path in [
        "opencollection.yml",
        "workspace.yml",
        ".env",
        "environments",
        "f/folder.yml",
        "f/g/folder.yml",
    ] {
        assert!(looked_up(path), "{path}");
    }
    for path in [
        "a.yml",
        "f",
        "f/environments",
        "f/workspace.yml",
        "environments/dev.yml",
        "environments/folder.yml",
    ] {
        assert!(!looked_up(path), "{path}");
    }
}

#[test]
fn a_file_is_looked_up_name_by_name() {
    let (dir, out) = (dir_with(&["a.txt"]), dir_with(&["o.txt"]));
    fs::create_dir(dir.path().join("f")).expect("mkdir");
    fs::write(dir.path().join("f/b.txt"), "b").expect("write");
    link(out.path(), &dir.path().join("l"));
    link(&out.path().join("o.txt"), &dir.path().join("l.txt"));
    for (rel, want) in [
        ("a.txt", FileAt::File),
        ("f/b.txt", FileAt::File),
        ("gone.txt", FileAt::Missing),
        ("gone/b.txt", FileAt::Missing),
        ("f", FileAt::NotAFile),
        ("a.txt/b.txt", FileAt::NotAFile),
        ("l.txt", FileAt::Linked),
        ("l/o.txt", FileAt::Linked),
        ("l/gone.txt", FileAt::Linked),
    ] {
        let found = file_at(dir.path(), rel).expect("looked up");
        assert_eq!(found, want, "{rel}");
    }
}

#[test]
fn a_name_in_another_spelling_is_not_the_file() {
    let dir = dir_with(&["Notes.txt", "Folder.yml"]);
    fs::create_dir(dir.path().join("Sub")).expect("mkdir");
    fs::write(dir.path().join("Sub/n.txt"), "n").expect("write");
    fs::create_dir(dir.path().join("f")).expect("mkdir");
    fs::write(dir.path().join("f/Folder.yml"), "s").expect("write");
    let ignores_case = dir.path().join("NOTES.TXT").exists();
    assert!(ignores_case || !cfg!(windows), "names ignore case there");
    let other = |same| if ignores_case { same } else { FileAt::Missing };
    for (rel, want) in [
        ("notes.txt", other(FileAt::Renamed)),
        ("sub/n.txt", other(FileAt::Renamed)),
        // The folder's name decides, whether or not the file is there.
        ("sub/gone.txt", other(FileAt::Renamed)),
        // A collection reads its settings under any spelling, and the root has no `folder.yml`.
        ("f/folder.yml", other(FileAt::File)),
        ("folder.yml", other(FileAt::Renamed)),
        ("Notes.txt", FileAt::File),
        ("Sub/n.txt", FileAt::File),
    ] {
        let found = file_at(dir.path(), rel).expect("looked up");
        assert_eq!(found, want, "{rel}");
    }
}

// Only a file is read as settings, so for a folder of that name the spelling counts.
#[test]
fn a_folder_named_as_settings_is_found_under_its_own_spelling_alone() {
    let dir = dir_with(&[]);
    for folder in ["Folder.yml", "f/Folder.yml"] {
        fs::create_dir_all(dir.path().join(folder)).expect("mkdir");
        fs::write(dir.path().join(folder).join("x.txt"), "x").expect("write");
    }
    let ignores_case = dir.path().join("FOLDER.YML").exists();
    assert!(ignores_case || !cfg!(windows), "names ignore case there");
    let other = match ignores_case {
        true => FileAt::Renamed,
        false => FileAt::Missing,
    };
    let at = |rel: &str| file_at(dir.path(), rel).expect("looked up");
    for (rel, respelled) in [
        ("Folder.yml/x.txt", "folder.yml/x.txt"),
        ("f/Folder.yml/x.txt", "f/folder.yml/x.txt"),
    ] {
        assert_eq!(at(rel), FileAt::File, "{rel}");
        assert_eq!(at(respelled), other, "{respelled}");
    }
}

/// Names that `ItemPath` refuses, which a teammate's files may have.
#[cfg(unix)]
#[test]
fn a_file_no_item_could_be_is_found() {
    let dir = dir_with(&["a:b.txt", "a\\b.txt"]);
    for rel in ["a:b.txt", "a\\b.txt"] {
        assert_eq!(file_at(dir.path(), rel).expect("looked up"), FileAt::File);
    }
}

#[cfg(unix)]
#[test]
fn a_folder_that_cannot_be_listed_is_an_error() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = dir_with(&[]);
    let sub = dir.path().join("sub");
    fs::create_dir(&sub).expect("mkdir");
    for name in ["n.txt", "folder.yml"] {
        fs::write(sub.join(name), "n").expect("write");
    }
    let mode = |bits| fs::set_permissions(&sub, fs::Permissions::from_mode(bits)).expect("mode");
    mode(0o311);
    // Root lists every folder, so there is nothing to see then.
    let hidden = fs::read_dir(&sub).is_err();
    let found = ["sub/n.txt", "sub/folder.yml"].map(|rel| file_at(dir.path(), rel));
    mode(0o755);
    if hidden {
        for found in found {
            assert!(
                matches!(&found, Err(Refusal::Io { path, .. }) if *path == sub),
                "{found:?}"
            );
        }
    }
}
