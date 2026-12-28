//! A save whose file would not read back is refused before the disk changes. `1` and `1.0` are two
//! keys that are both written `1`, so a file with both loads but cannot be written.

use crate::tree_support;

use apinata_core::{Collection, DropTarget, MemoryStore, SaveError, TreeError, VarValue};
use std::fs;
use std::path::Path;
use tree_support::{ROOT, exists, folder, ip, open, read, request};

const REFUSED: &str = "not saved: the file would not read back correctly";

/// `request(name, seq)` with two keys that are written alike.
fn alike(name: &str, seq: u64) -> String {
    format!("{}note:\n  1: a\n  1.0: b\n", request(name, seq))
}

/// Every name in `dir`, hidden ones included.
fn names(dir: &Path) -> Vec<String> {
    let entries = fs::read_dir(dir).expect("lists");
    let mut names: Vec<String> = entries
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn a_save_that_would_not_read_back_keeps_the_file_and_the_edit() {
    let text = alike("a", 1);
    let (dir, mut c) = open(&[("opencollection.yml", ROOT), ("a.yml", &text)]);
    let file = c.request_mut(&ip("a.yml")).expect("loads");
    file.set_url("https://x.test/mine");
    let error = file.save().expect_err("refused");
    let SaveError::Io { path, source } = &error else {
        panic!("{error:?}")
    };
    assert_eq!(path, &dir.path().join("a.yml"));
    assert_eq!(source.kind(), std::io::ErrorKind::InvalidData);
    assert_eq!(source.to_string(), format!("{REFUSED} (note)"));
    assert!(file.is_dirty() && file.url() == "https://x.test/mine");
    c.save_overwrite(&dir.path().join("a.yml"))
        .expect_err("refused");
    assert_eq!(read(&dir, "a.yml"), text);
    assert_eq!(names(dir.path()), ["a.yml", "opencollection.yml"]);
}

// An unsaved edit makes the writer write the copy, which else is the text of the file.
#[test]
fn a_clone_that_would_not_read_back_leaves_nothing() {
    let edit = |c: &mut Collection, rel| {
        let request = c.request_mut(&ip(rel)).expect("there");
        request.set_url("https://x.test/mine");
    };
    let text = alike("a", 1);
    let (dir, mut c) = open(&[("opencollection.yml", ROOT), ("a.yml", &text)]);
    edit(&mut c, "a.yml");
    let error = c.clone_request(&ip("a.yml"), "b").expect_err("refused");
    assert!(matches!(error, TreeError::Io { .. }), "{error:?}");
    assert!(error.to_string().ends_with("(note)"), "{error}");
    assert_eq!(names(dir.path()), ["a.yml", "opencollection.yml"]);
    assert!(c.request(&ip("b.yml")).is_none());

    let (dir, mut c) = open(&[
        ("opencollection.yml", ROOT),
        ("f/folder.yml", &folder("f", 1)),
        ("f/a.yml", &request("a", 1)),
        ("f/g/x.yml", &text),
    ]);
    edit(&mut c, "f/g/x.yml");
    c.clone_folder(&ip("f"), "h").expect_err("refused");
    assert_eq!(names(dir.path()), ["f", "opencollection.yml"]);
    assert!(c.folder(&ip("h")).is_none());
}

// Only a file without a place for its new `seq` is written afresh. An empty one sorts as 1, so with
// another sibling at 1 before it this file still gets a number.
#[test]
fn a_renumbering_stops_at_a_file_that_would_not_read_back() {
    let nowhere = alike("x", 1).replace("seq: 1", "seq:");
    let (a, b) = (request("a", 1), request("b", 1));
    let files = [
        ("opencollection.yml", ROOT),
        ("a.yml", a.as_str()),
        ("b.yml", b.as_str()),
        ("x.yml", nowhere.as_str()),
    ];
    let (dir, mut c) = open(&files);
    let error = c.delete(&ip("a.yml")).expect_err("the delete stands");
    assert!(
        matches!(error, TreeError::DeletedRenumber { .. }),
        "{error:?}"
    );
    assert!(error.to_string().contains(REFUSED), "{error}");
    assert!(!exists(&dir, "a.yml"));
    assert_eq!(read(&dir, "x.yml"), nowhere);
    assert_eq!(names(dir.path()), ["b.yml", "opencollection.yml", "x.yml"]);

    let (dir, mut c) = open(&files);
    let to = DropTarget::Before(ip("a.yml"));
    let error = c.move_item(&ip("b.yml"), to).expect_err("refused");
    assert!(error.to_string().contains(REFUSED), "{error}");
    assert_eq!(read(&dir, "x.yml"), nowhere);
    let shown = c.request(&ip("x.yml")).expect("still there");
    assert!(!shown.is_dirty(), "memory matches the disk again");
}

#[test]
fn an_environment_that_would_not_read_back_keeps_its_old_values() {
    let text = "name: dev\nvariables:\n  - name: host\n    value: old\nnote: {1: a, 1.0: b}\n";
    let (dir, mut c) = open(&[("opencollection.yml", ROOT), ("environments/dev.yml", text)]);
    let store = MemoryStore::new();
    for error in [
        c.set_variable_text("dev", "host", "new")
            .expect_err("refused"),
        c.remove_variable("dev", "host", false, &store)
            .expect_err("refused"),
        c.rename_environment("dev", "prod", &store)
            .expect_err("refused"),
    ] {
        assert!(
            error.to_string().ends_with(&format!("{REFUSED} (note)")),
            "{error}"
        );
        let env = c.environment("dev").expect("keeps its name");
        assert!(!env.is_dirty());
        assert!(env.variables()[0].value == VarValue::Text("old".into()));
    }
    assert_eq!(read(&dir, "environments/dev.yml"), text);
    assert_eq!(names(&dir.path().join("environments")), ["dev.yml"]);
}

/// Every file of the vendored collections that loads can still be saved after an edit.
#[test]
fn the_fixtures_still_save() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/bruno");
    let mut open_dirs = vec![fixtures];
    let mut saved = 0;
    while let Some(at) = open_dirs.pop() {
        for entry in fs::read_dir(&at).expect("lists") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                open_dirs.push(path);
                continue;
            }
            let text = fs::read_to_string(&path).unwrap_or_default();
            if path.extension().is_none_or(|e| e != "yml") || !text.contains("http:") {
                continue;
            }
            let (dir, mut c) = open(&[("opencollection.yml", ROOT), ("r.yml", &text)]);
            let Some(file) = c.request_mut(&ip("r.yml")) else {
                continue;
            };
            file.set_url("https://x.test/edited");
            file.save()
                .unwrap_or_else(|e| panic!("{}: {e}", path.display()));
            assert!(read(&dir, "r.yml").contains("x.test/edited"));
            saved += 1;
        }
    }
    assert!(saved > 5, "{saved}");
}
